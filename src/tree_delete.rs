//! Windows fast path for deleting a whole directory tree (no filters).
//!
//! Each Rayon task enumerates one directory through a handle opened
//! relative to its parent's handle, deletes its files right away, recurses
//! into subdirectories in parallel and removes the directory as soon as its
//! subtree is empty. Compared with a scan-then-delete pipeline this needs no
//! channels, no per-depth barriers and no extra metadata syscalls:
//! attributes (directory / reparse point) arrive with the listing itself.
//!
//! Safety properties preserved from the generic path:
//! * reparse points (symlinks, junctions) are removed as links and never
//!   traversed;
//! * nothing below the root is ever addressed by path: directories are
//!   opened, and every entry is opened for deletion, relative to its
//!   parent's verified handle with `FILE_OPEN_REPARSE_POINT`. Swapping a
//!   path component for a junction mid-run therefore cannot redirect the
//!   traversal *or a single delete* into another tree (which matters most
//!   for elevated runs);
//! * an entry is opened as the type the listing reported, so a directory
//!   swapped in where a file was is never acted on;
//! * a directory is removed only when every child was removed, so a locked
//!   file produces one error instead of a cascade up to the root;
//! * stop/pause requests are honoured between directories and file chunks.
#![cfg(windows)]

use std::io;
use std::os::windows::io::OwnedHandle;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use rayon::prelude::*;

use crate::parallelism::Impact;
use crate::winapi::{
    self, DirHandle, DirListing, ACCESS_DELETE, ACCESS_WRITE_ATTRIBUTES, ACCESS_WRITE_DATA,
    FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_REPARSE_POINT,
};

/// One child from a directory listing: its bare UTF-16 name (to open it
/// relative to the parent's handle) and the attributes the listing reported.
/// The full `PathBuf` is constructed lazily only on error or subdirectory descent.
struct Entry {
    name: Vec<u16>,
    attributes: u32,
}

impl Entry {
    fn as_ref(&self) -> EntryRef<'_> {
        EntryRef {
            name: &self.name,
            attributes: self.attributes,
        }
    }
}

#[derive(Clone, Copy)]
struct EntryMeta {
    name_start: u32,
    name_len: u32,
    attributes: u32,
}

#[derive(Clone, Copy)]
struct EntryRef<'a> {
    name: &'a [u16],
    attributes: u32,
}

impl EntryRef<'_> {
    fn is_dir(self) -> bool {
        self.attributes & FILE_ATTRIBUTE_DIRECTORY != 0
    }

    fn is_link(self) -> bool {
        self.attributes & FILE_ATTRIBUTE_REPARSE_POINT != 0
    }
}

/// Profile-controlled leaf batches keep wide-directory memory bounded.
fn file_chunk_size(impact: Impact) -> usize {
    impact.batch_size()
}

/// Parallel recursion depth after which a subtree is finished iteratively.
/// Rayon frames are deep; this keeps pathological trees (thousands of
/// nested levels) from overflowing worker stacks.
const MAX_PARALLEL_DEPTH: usize = 48;

/// Receives every failed entry. Implemented by `delete.rs` so failures land
/// in the same capped report as the generic pipeline.
pub(crate) trait FailureSink: Sync {
    fn record(&self, path: &Path, err: &io::Error);
}

pub(crate) struct EntryRemover {
    impact: Impact,
    shred: bool,
    posix_supported: AtomicBool,
}

impl EntryRemover {
    pub(crate) fn new(impact: Impact, shred: bool) -> Self {
        Self {
            impact,
            shred,
            posix_supported: AtomicBool::new(true),
        }
    }

    /// Remove `name` from `parent`. Reparse points (`is_link == true`) are
    /// always unlinked, never shredded or traversed.
    pub(crate) fn remove(
        &self,
        parent: &DirHandle,
        name: &[u16],
        is_dir: bool,
        is_link: bool,
    ) -> io::Result<()> {
        if self.shred && !is_dir && !is_link {
            return self.shred_entry(parent, name);
        }
        self.unlink(parent, name, is_dir)
    }

    /// Remove `name` from `parent` without needing to know file vs dir type
    /// upfront (reparse points are always unlinked, never traversed).
    pub(crate) fn unlink_any(&self, parent: &DirHandle, name: &[u16]) -> io::Result<()> {
        match parent.delete_file_on_close(name) {
            winapi::FastDeleteOutcome::Deleted => return Ok(()),
            winapi::FastDeleteOutcome::IsDir | winapi::FastDeleteOutcome::Fallback => {}
            winapi::FastDeleteOutcome::Err(err) => return Err(err),
        }
        let handle = parent.open_nt_entry_any(name)?;
        match self.delete_open_nt(&handle) {
            Err(err)
                if err.kind() == io::ErrorKind::PermissionDenied
                    && !matches!(err.raw_os_error(), Some(32 | 33)) =>
            {
                drop(handle);
                let Ok(handle) =
                    parent.open_entry_any(name, ACCESS_DELETE | ACCESS_WRITE_ATTRIBUTES)
                else {
                    return Err(err);
                };
                if !winapi::clear_readonly(&handle).unwrap_or(false) {
                    return Err(err);
                }
                self.delete_open(&handle)
            }
            other => other,
        }
    }

    /// Delete an already-open empty directory handle.
    pub(crate) fn delete_open_dir(&self, dir: &DirHandle) -> io::Result<()> {
        if self.shred {
            return self.delete_open_dir_once(dir);
        }
        crate::delete::retry::retry_pinned(dir, self.impact, |held| self.delete_open_dir_once(held))
    }
    fn delete_open_dir_once(&self, dir: &DirHandle) -> io::Result<()> {
        if self.posix_supported.load(Ordering::Relaxed) {
            match dir.delete_posix() {
                Err(err) if winapi::is_posix_delete_unsupported(&err) => {
                    self.posix_supported.store(false, Ordering::Relaxed);
                }
                other => return other,
            }
        }
        dir.delete_legacy()
    }

    fn delete_open_nt(&self, handle: &winapi::NtHandle) -> io::Result<()> {
        if self.shred {
            return self.delete_open_nt_once(handle);
        }
        crate::delete::retry::retry_pinned(handle, self.impact, |held| {
            self.delete_open_nt_once(held)
        })
    }
    fn delete_open_nt_once(&self, handle: &winapi::NtHandle) -> io::Result<()> {
        if self.posix_supported.load(Ordering::Relaxed) {
            match handle.delete_posix() {
                Err(err) if winapi::is_posix_delete_unsupported(&err) => {
                    self.posix_supported.store(false, Ordering::Relaxed);
                }
                other => return other,
            }
        }
        handle.delete_legacy()
    }

    /// Delete the entry `name` of `parent` (a link is removed as a link).
    fn unlink(&self, parent: &DirHandle, name: &[u16], is_dir: bool) -> io::Result<()> {
        let handle = parent.open_nt_entry(name, is_dir)?;
        match self.delete_open_nt(&handle) {
            Err(err)
                if err.kind() == io::ErrorKind::PermissionDenied
                    && !matches!(err.raw_os_error(), Some(32 | 33)) =>
            {
                drop(handle);
                // A read-only entry on a volume without POSIX delete: the
                // attribute has to go first, which needs a handle with
                // FILE_WRITE_ATTRIBUTES.
                let Ok(handle) =
                    parent.open_entry(name, ACCESS_DELETE | ACCESS_WRITE_ATTRIBUTES, is_dir)
                else {
                    return Err(err);
                };
                if !winapi::clear_readonly(&handle).unwrap_or(false) {
                    return Err(err);
                }
                self.delete_open(&handle)
            }
            other => other,
        }
    }

    /// Overwrite and delete the file `name` of `parent` through a single
    /// handle opened relative to it.
    fn shred_entry(&self, parent: &DirHandle, name: &[u16]) -> io::Result<()> {
        let access = ACCESS_DELETE | ACCESS_WRITE_DATA;
        let handle = match parent.open_entry(name, access, false) {
            // Read-only files refuse write access: clear the attribute first.
            Err(err)
                if err.kind() == io::ErrorKind::PermissionDenied
                    && !matches!(err.raw_os_error(), Some(32 | 33)) =>
            {
                let attrs = parent.open_entry(name, ACCESS_WRITE_ATTRIBUTES, false)?;
                if !winapi::clear_readonly(&attrs)? {
                    return Err(err);
                }
                drop(attrs);
                parent.open_entry(name, access, false)?
            }
            other => other?,
        };
        let mut file = std::fs::File::from(handle);
        let outcome = crate::shred::overwrite(&mut file, 3)?;
        let handle = OwnedHandle::from(file);
        if matches!(outcome, crate::shred::Overwrite::Done) {
            // Best effort: the deleted entry must not reveal the old name.
            let scrubbed: Vec<u16> = crate::shred::random_name().encode_utf16().collect();
            let _ = winapi::rename_in_place(&handle, &scrubbed);
        }
        self.delete_open(&handle)
    }

    /// Delete an open entry: POSIX semantics where the volume supports
    /// them, the classic disposition otherwise.
    fn delete_open(&self, handle: &OwnedHandle) -> io::Result<()> {
        if self.shred {
            return self.delete_open_once(handle);
        }
        crate::delete::retry::retry_pinned(handle, self.impact, |held| self.delete_open_once(held))
    }
    fn delete_open_once(&self, handle: &OwnedHandle) -> io::Result<()> {
        if self.posix_supported.load(Ordering::Relaxed) {
            match winapi::delete_posix(handle) {
                Err(err) if winapi::is_posix_delete_unsupported(&err) => {
                    self.posix_supported.store(false, Ordering::Relaxed);
                }
                other => return other,
            }
        }
        winapi::delete_legacy(handle)
    }
}

pub(crate) struct TreeDeleter<'a> {
    impact: Impact,
    sink: &'a dyn FailureSink,
    /// Entries removed so far (files, links and directories).
    removed: &'a AtomicU64,
    on_progress: Option<&'a (dyn Fn(u64) + Sync)>,
    remover: EntryRemover,
}

impl<'a> TreeDeleter<'a> {
    pub fn new(
        shred: bool,
        impact: Impact,
        sink: &'a dyn FailureSink,
        removed: &'a AtomicU64,
        on_progress: Option<&'a (dyn Fn(u64) + Sync)>,
    ) -> Self {
        Self {
            impact,
            sink,
            removed,
            on_progress,
            remover: EntryRemover::new(impact, shred),
        }
    }

    /// Delete everything below `root` (the root itself is kept). Returns
    /// `true` when the subtree is empty afterwards.
    pub fn clear(&self, root: &Path) -> bool {
        match DirHandle::open(root) {
            Ok(handle) => self.clear_dir(&handle, root, 0),
            // A root that vanished meanwhile is already in the goal state.
            Err(err) if err.kind() == io::ErrorKind::NotFound => true,
            Err(err) => {
                self.sink.record(root, &err);
                false
            }
        }
    }

    /// Delete a direct child directory `name` (at `sub_path`) relative to an
    /// already-opened `parent` handle.
    pub fn delete_child_dir(
        &self,
        parent: &DirHandle,
        sub_path: &Path,
        name: &[u16],
    ) -> io::Result<()> {
        crate::stop::wait_if_paused();
        if crate::stop::is_stop_requested() {
            return Err(io::Error::new(
                io::ErrorKind::Interrupted,
                "cancelled by user",
            ));
        }
        let (handle, has_delete_access) = match parent.open_child_for_delete(name) {
            Ok(h) => (h, true),
            Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(err)
                if err.kind() == io::ErrorKind::PermissionDenied
                    && !matches!(err.raw_os_error(), Some(32 | 33)) =>
            {
                match parent.open_child(name) {
                    Ok(h) => (h, false),
                    Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
                    Err(e) => return Err(e),
                }
            }
            Err(err) => return Err(err),
        };
        let cleared = self.clear_dir(&handle, sub_path, 0);
        if !cleared {
            drop(handle);
            if crate::stop::is_stop_requested() {
                return Err(io::Error::new(
                    io::ErrorKind::Interrupted,
                    "cancelled by user",
                ));
            }
            // The caller attaches this root's own bounded report. Do not
            // expose an anonymous error for a failed descendant.
            return Err(io::Error::other("directory not completely processed"));
        }
        if has_delete_access {
            match self.remover.delete_open_dir(&handle) {
                Ok(()) => {
                    drop(handle);
                    self.record_removed();
                    return Ok(());
                }
                Err(err) if err.kind() == io::ErrorKind::NotFound => {
                    drop(handle);
                    return Ok(());
                }
                Err(err)
                    if err.kind() == io::ErrorKind::PermissionDenied
                        && !matches!(err.raw_os_error(), Some(32 | 33)) => {}
                Err(err) => {
                    drop(handle);
                    return Err(err);
                }
            }
        }
        drop(handle);
        match self.remover.remove(parent, name, true, false) {
            Ok(()) => {
                self.record_removed();
                Ok(())
            }
            Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(err) => Err(err),
        }
    }

    fn clear_dir(&self, handle: &DirHandle, dir: &Path, depth: usize) -> bool {
        if depth >= MAX_PARALLEL_DEPTH {
            return self.clear_dir_iterative(handle, dir);
        }
        let capacity =
            crate::parallelism::queue_capacity_for(rayon::current_num_threads(), self.impact);
        let mut files: Vec<EntryMeta> = Vec::new();
        let mut subdirs: Vec<EntryMeta> = Vec::new();
        let mut names: Vec<u16> = Vec::new();
        let mut clean = true;
        let mut flush =
            |files: &mut Vec<EntryMeta>, subdirs: &mut Vec<EntryMeta>, names: &mut Vec<u16>| {
                crate::stop::wait_if_paused();
                if crate::stop::is_stop_requested() {
                    clean = false;
                    files.clear();
                    subdirs.clear();
                    names.clear();
                    return;
                }
                let entry_ref = |meta: EntryMeta| -> EntryRef<'_> {
                    let start = meta.name_start as usize;
                    let end = start + meta.name_len as usize;
                    EntryRef {
                        name: &names[start..end],
                        attributes: meta.attributes,
                    }
                };
                let chunk_size = file_chunk_size(self.impact);
                if files.len() >= 32 {
                    let threads = rayon::current_num_threads().max(1);
                    let cs = (files.len() / threads).clamp(16, chunk_size);
                    clean &= files
                        .par_chunks(cs)
                        .map(|chunk| {
                            chunk.iter().fold(true, |ok, &meta| {
                                ok & self.remove(handle, dir, entry_ref(meta))
                            })
                        })
                        .reduce(|| true, |a, b| a & b);
                } else {
                    for &meta in files.iter() {
                        clean &= self.remove(handle, dir, entry_ref(meta));
                    }
                }
                files.clear();

                if subdirs.len() >= 2 {
                    clean &= subdirs
                        .par_iter()
                        .map(|&meta| self.clear_subdir(handle, dir, entry_ref(meta), depth + 1))
                        .reduce(|| true, |a, b| a & b);
                } else {
                    for &meta in subdirs.iter() {
                        clean &= self.clear_subdir(handle, dir, entry_ref(meta), depth + 1);
                    }
                }
                subdirs.clear();
                names.clear();
            };
        crate::stop::wait_if_paused();
        if crate::stop::is_stop_requested() {
            return false;
        }
        let listed = handle.for_each_entry_while(|raw| {
            if crate::stop::is_stop_requested() {
                return false;
            }
            // A count cap alone is insufficient on filesystems supporting
            // unusually long names. Keep scratch names within 64 Ki UTF-16 units.
            if names.len().saturating_add(raw.name.len()) > 64 * 1024 {
                flush(&mut files, &mut subdirs, &mut names);
            }
            let name_start = names.len() as u32;
            let name_len = raw.name.len() as u32;
            names.extend_from_slice(raw.name);
            let meta = EntryMeta {
                name_start,
                name_len,
                attributes: raw.attributes,
            };
            if raw.is_dir() && !raw.is_reparse_point() {
                subdirs.push(meta);
            } else {
                files.push(meta);
            }
            if files.len() + subdirs.len() == capacity {
                flush(&mut files, &mut subdirs, &mut names);
                crate::parallelism::yield_between_batches(self.impact);
            }
            true
        });
        if let Err(err) = listed {
            if err.kind() != io::ErrorKind::NotFound {
                self.sink.record(dir, &err);
                return false;
            }
        }
        if !files.is_empty() || !subdirs.is_empty() {
            flush(&mut files, &mut subdirs, &mut names);
        }
        clean && !crate::stop::is_stop_requested()
    }

    /// Open `sub` relative to its parent's handle, empty it, then remove it.
    fn clear_subdir(
        &self,
        parent: &DirHandle,
        parent_dir: &Path,
        sub: EntryRef<'_>,
        depth: usize,
    ) -> bool {
        crate::stop::wait_if_paused();
        if crate::stop::is_stop_requested() {
            return false;
        }
        let sub_path = winapi::join_wide(parent_dir, sub.name);
        let (handle, has_delete_access) = match parent.open_child_for_delete(sub.name) {
            Ok(h) => (h, true),
            Err(err) if err.kind() == io::ErrorKind::NotFound => return true,
            Err(err)
                if err.kind() == io::ErrorKind::PermissionDenied
                    && !matches!(err.raw_os_error(), Some(32 | 33)) =>
            {
                match parent.open_child(sub.name) {
                    Ok(h) => (h, false),
                    Err(e) if e.kind() == io::ErrorKind::NotFound => return true,
                    Err(e) => {
                        self.sink.record(&sub_path, &e);
                        return false;
                    }
                }
            }
            Err(err) => {
                self.sink.record(&sub_path, &err);
                return false;
            }
        };
        let cleared = self.clear_dir(&handle, &sub_path, depth);
        if !cleared {
            drop(handle);
            return false;
        }
        if has_delete_access {
            match self.remover.delete_open_dir(&handle) {
                Ok(()) => {
                    drop(handle);
                    self.record_removed();
                    return true;
                }
                Err(err) if err.kind() == io::ErrorKind::NotFound => {
                    drop(handle);
                    return true;
                }
                Err(err)
                    if err.kind() == io::ErrorKind::PermissionDenied
                        && !matches!(err.raw_os_error(), Some(32 | 33)) => {}
                Err(err) => {
                    drop(handle);
                    self.sink.record(&sub_path, &err);
                    return false;
                }
            }
        }
        drop(handle);
        self.remove(parent, parent_dir, sub)
    }

    /// Stack-based post-order traversal beyond the Rayon recursion limit.
    /// Each ancestor keeps only its cursor and one small kernel page.
    fn clear_dir_iterative(&self, root_handle: &DirHandle, root: &Path) -> bool {
        struct Frame {
            child: Option<(Entry, PathBuf, DirHandle)>,
            listing: DirListing,
            clean: bool,
        }
        let frame = |child| Frame {
            child,
            listing: DirListing::default(),
            clean: true,
        };
        let mut stack = vec![frame(None)];
        let mut processed = 0;
        loop {
            crate::stop::wait_if_paused();
            if crate::stop::is_stop_requested() {
                return false;
            }
            let depth = MAX_PARALLEL_DEPTH + stack.len();
            let top = stack.last_mut().expect("root frame remains until return");
            let (dir, handle) = top
                .child
                .as_ref()
                .map_or((root, root_handle), |(_, path, handle)| {
                    (path.as_path(), handle)
                });
            match top.listing.next(handle) {
                Ok(Some(raw)) => {
                    let next = Entry {
                        name: raw.name.to_vec(),
                        attributes: raw.attributes,
                    };
                    if raw.is_dir() && !raw.is_reparse_point() {
                        let next_path = winapi::join_wide(dir, &next.name);
                        if depth >= crate::scan::DEPTH_LIMIT {
                            self.sink.record(&next_path, &crate::scan::depth_limit());
                            top.clean = false;
                            continue;
                        }
                        match handle.open_child(&next.name) {
                            Ok(child) => stack.push(frame(Some((next, next_path, child)))),
                            Err(err) if err.kind() == io::ErrorKind::NotFound => {}
                            Err(err) => {
                                self.sink.record(&next_path, &err);
                                top.clean = false;
                            }
                        }
                    } else {
                        top.clean &= self.remove(handle, dir, next.as_ref());
                    }
                    processed += 1;
                    if processed == self.impact.batch_size() {
                        crate::parallelism::yield_between_batches(self.impact);
                        processed = 0;
                    }
                    continue;
                }
                Ok(None) => {}
                Err(err) if err.kind() == io::ErrorKind::NotFound => {}
                Err(err) => {
                    self.sink.record(dir, &err);
                    top.clean = false;
                }
            }
            let done = stack.pop().expect("listing frame exists");
            let Some((entry, _path, handle)) = done.child else {
                return done.clean;
            };
            drop(handle);
            let parent = stack.last_mut().expect("child has a parent");
            let (parent_dir, parent_handle) = parent
                .child
                .as_ref()
                .map_or((root, root_handle), |(_, path, handle)| {
                    (path.as_path(), handle)
                });
            parent.clean &= done.clean && self.remove(parent_handle, parent_dir, entry.as_ref());
        }
    }

    #[inline]
    fn record_removed(&self) {
        let n = self.removed.fetch_add(1, Ordering::Relaxed) + 1;
        if let Some(cb) = self.on_progress {
            // Batch notifications: indicatif and the GUI poll anyway.
            if n.is_multiple_of(64) {
                cb(n);
            }
        }
    }

    /// Remove one entry of `parent`, recording any failure. Returns `true`
    /// on success.
    fn remove(&self, parent: &DirHandle, parent_dir: &Path, entry: EntryRef<'_>) -> bool {
        if crate::stop::is_stop_requested() {
            return false;
        }
        match self.remove_entry(parent, parent_dir, entry) {
            Ok(()) => {
                self.record_removed();
                true
            }
            Err(err) if err.kind() == io::ErrorKind::NotFound => true,
            Err(err)
                if err.kind() == io::ErrorKind::Interrupted && crate::stop::is_stop_requested() =>
            {
                false
            }
            Err(err) => {
                let path = winapi::join_wide(parent_dir, entry.name);
                self.sink.record(&path, &err);
                false
            }
        }
    }

    fn remove_entry(
        &self,
        parent: &DirHandle,
        parent_dir: &Path,
        entry: EntryRef<'_>,
    ) -> io::Result<()> {
        #[cfg(test)]
        if crate::delete::is_injected_failure(&winapi::join_wide(parent_dir, entry.name)) {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "injected remove_file failure",
            ));
        }
        let _ = parent_dir;

        self.remover
            .remove(parent, entry.name, entry.is_dir(), entry.is_link())
    }
}
