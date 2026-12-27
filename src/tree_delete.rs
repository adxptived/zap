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
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};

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

/// Zero-allocation path chain for recursive traversal. A `PathBuf` is only
/// materialized on the cold error path or when falling back to iterative
/// traversal beyond `MAX_PARALLEL_DEPTH`.
#[derive(Clone, Copy)]
enum LazyPath<'a> {
    Root(&'a Path),
    Child {
        parent: &'a LazyPath<'a>,
        name: &'a [u16],
    },
}

impl LazyPath<'_> {
    fn to_path_buf(self) -> PathBuf {
        let mut segments: Vec<&[u16]> = Vec::new();
        let mut cur = self;
        let root = loop {
            match cur {
                LazyPath::Root(p) => break p,
                LazyPath::Child { parent, name } => {
                    segments.push(name);
                    cur = *parent;
                }
            }
        };
        let mut path = root.to_path_buf();
        for name in segments.into_iter().rev() {
            path = winapi::join_wide(&path, name);
        }
        path
    }

    fn join_wide(self, name: &[u16]) -> PathBuf {
        let base = self.to_path_buf();
        winapi::join_wide(&base, name)
    }
}

struct InFlightGuard<'a>(&'a AtomicUsize);

impl Drop for InFlightGuard<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::Relaxed);
    }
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
    shred_passes: usize,
    posix_supported: AtomicBool,
}

impl EntryRemover {
    pub(crate) fn new(impact: Impact, shred: bool) -> Self {
        Self::with_shred_passes(impact, shred, crate::shred::DEFAULT_SHRED_PASSES)
    }

    pub(crate) fn with_shred_passes(impact: Impact, shred: bool, shred_passes: usize) -> Self {
        Self {
            impact,
            shred,
            shred_passes: crate::shred::clamp_shred_passes(shred_passes),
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
        // Not delete-on-close: that keeps the name while another program has
        // the file open, although the call already reported success.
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
                // Attributes are shared by every hard link, so a name
                // outside this tree would lose its protection too.
                if winapi::handle_link_count(&attrs)? > 1 {
                    drop(attrs);
                    return self.unlink(parent, name, false);
                }
                if !winapi::clear_readonly(&attrs)? {
                    return Err(err);
                }
                drop(attrs);
                parent.open_entry(name, access, false)?
            }
            other => other?,
        };
        let mut file = std::fs::File::from(handle);
        let outcome = crate::shred::overwrite(&mut file, self.shred_passes)?;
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

    pub fn with_shred_passes(mut self, passes: usize) -> Self {
        self.remover = EntryRemover::with_shred_passes(self.impact, self.remover.shred, passes);
        self
    }

    /// Delete everything below the open directory `root` (the root itself is
    /// kept). Returns `true` when the subtree is empty afterwards.
    pub fn clear_open(&self, handle: &DirHandle, root: &Path) -> bool {
        self.clear_dir(handle, LazyPath::Root(root), 0, false)
    }

    /// Remove the emptied root through the handle its contents went through.
    pub fn delete_open_root(&self, handle: &DirHandle) -> io::Result<()> {
        self.remover.delete_open_dir(handle)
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
            Err(err)
                if err.kind() == io::ErrorKind::PermissionDenied
                    && !matches!(err.raw_os_error(), Some(32 | 33)) =>
            {
                (parent.open_child(name)?, false)
            }
            Err(err) => return Err(err),
        };
        let cleared = self.clear_dir(&handle, LazyPath::Root(sub_path), 0, false);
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

    fn clear_dir(
        &self,
        handle: &DirHandle,
        dir: LazyPath<'_>,
        depth: usize,
        parallel_siblings: bool,
    ) -> bool {
        if depth >= MAX_PARALLEL_DEPTH {
            let root_path = dir.to_path_buf();
            return self.clear_dir_iterative(handle, &root_path);
        }
        // When we are already executing on a worker dedicated to this sibling
        // directory, avoid `rayon::scope`, heap `Vec` allocations, and UTF-16
        // filename copies: delete regular files directly from `DirListing`'s
        // thread-local buffer, and only fan out if multiple subdirs appear.
        if parallel_siblings {
            return self.clear_dir_inline(handle, dir, depth);
        }
        let workers = rayon::current_num_threads().max(1);
        // Dispatch subdirs in large balanced batches (avoiding many competing
        // nested `par_iter()` calls in `rayon::scope`), while streaming files
        // in fine 64-entry async chunks for large flat directories.
        let subdir_batch: usize = crate::parallelism::queue_capacity_for(workers, self.impact);
        let file_batch: usize = match self.impact {
            Impact::Low => 32,
            Impact::Balanced | Impact::Fast => 64,
        };
        let max_in_flight: usize = workers.saturating_mul(4).clamp(4, 64);
        let max_name_units: usize = match self.impact {
            Impact::Low => 64 * 1024,
            Impact::Balanced | Impact::Fast => 256 * 1024,
        };
        let mut files: Vec<EntryMeta> = Vec::new();
        let mut subdirs: Vec<EntryMeta> = Vec::new();
        let mut names: Vec<u16> = Vec::new();
        let mut sub_names: Vec<u16> = Vec::new();
        let clean = AtomicBool::new(true);
        let in_flight = AtomicUsize::new(0);

        crate::stop::wait_if_paused();
        if crate::stop::is_stop_requested() {
            return false;
        }

        let listed = rayon::scope(|scope| {
            let flush_subdirs = |subdirs: &mut Vec<EntryMeta>, sub_names: &mut Vec<u16>| {
                if subdirs.is_empty() {
                    return;
                }
                crate::stop::wait_if_paused();
                if crate::stop::is_stop_requested() {
                    clean.store(false, Ordering::Relaxed);
                    subdirs.clear();
                    sub_names.clear();
                    return;
                }
                if workers > 1 && subdirs.len() >= 2 {
                    let batch_subs = std::mem::take(subdirs);
                    let batch_sub_names = std::mem::take(sub_names);
                    let clean_ref = &clean;
                    scope.spawn(move |_| {
                        let ok = batch_subs
                            .par_iter()
                            .map(|&meta| {
                                let start = meta.name_start as usize;
                                let end = start + meta.name_len as usize;
                                let entry = EntryRef {
                                    name: &batch_sub_names[start..end],
                                    attributes: meta.attributes,
                                };
                                self.clear_subdir(handle, dir, entry, depth + 1, true)
                            })
                            .reduce(|| true, |a, b| a & b);
                        if !ok {
                            clean_ref.store(false, Ordering::Relaxed);
                        }
                    });
                } else {
                    for &meta in subdirs.iter() {
                        let start = meta.name_start as usize;
                        let end = start + meta.name_len as usize;
                        let entry = EntryRef {
                            name: &sub_names[start..end],
                            attributes: meta.attributes,
                        };
                        if !self.clear_subdir(handle, dir, entry, depth + 1, parallel_siblings) {
                            clean.store(false, Ordering::Relaxed);
                        }
                    }
                    subdirs.clear();
                    sub_names.clear();
                }
            };

            let flush_files = |files: &mut Vec<EntryMeta>, names: &mut Vec<u16>| {
                if files.is_empty() {
                    return;
                }
                crate::stop::wait_if_paused();
                if crate::stop::is_stop_requested() {
                    clean.store(false, Ordering::Relaxed);
                    files.clear();
                    names.clear();
                    return;
                }
                // Stream file chunks into `rayon::scope` asynchronously so
                // directory enumeration never stalls behind join barriers.
                // When `max_in_flight` batches are already queued, process
                // this batch inline to bound memory on multi-million-file dirs.
                if workers > 1 && in_flight.load(Ordering::Relaxed) < max_in_flight {
                    let batch_files = std::mem::replace(files, Vec::with_capacity(file_batch));
                    let batch_names = std::mem::replace(names, Vec::with_capacity(file_batch * 24));
                    let clean_ref = &clean;
                    let in_flight_ref = &in_flight;
                    in_flight_ref.fetch_add(1, Ordering::Relaxed);
                    scope.spawn(move |_| {
                        let _guard = InFlightGuard(in_flight_ref);
                        let mut ok = true;
                        let mut local_removed = 0u64;
                        for &meta in &batch_files {
                            let start = meta.name_start as usize;
                            let end = start + meta.name_len as usize;
                            let entry = EntryRef {
                                name: &batch_names[start..end],
                                attributes: meta.attributes,
                            };
                            ok &= self.remove_counted(handle, dir, entry, &mut local_removed);
                        }
                        self.record_removed_batch(local_removed);
                        if !ok {
                            clean_ref.store(false, Ordering::Relaxed);
                        }
                    });
                } else {
                    let mut ok = true;
                    let mut local_removed = 0u64;
                    for &meta in files.iter() {
                        let start = meta.name_start as usize;
                        let end = start + meta.name_len as usize;
                        let entry = EntryRef {
                            name: &names[start..end],
                            attributes: meta.attributes,
                        };
                        ok &= self.remove_counted(handle, dir, entry, &mut local_removed);
                    }
                    self.record_removed_batch(local_removed);
                    if !ok {
                        clean.store(false, Ordering::Relaxed);
                    }
                    files.clear();
                    names.clear();
                }
            };

            let listed = handle.for_each_entry_while(|raw| {
                if crate::stop::is_stop_requested() {
                    return false;
                }
                // A count cap alone is insufficient on filesystems supporting
                // unusually long names. Keep scratch names within bounded UTF-16 units.
                if names
                    .len()
                    .saturating_add(sub_names.len())
                    .saturating_add(raw.name.len())
                    > max_name_units
                {
                    flush_subdirs(&mut subdirs, &mut sub_names);
                    flush_files(&mut files, &mut names);
                }
                if raw.is_dir() && !raw.is_reparse_point() {
                    let name_start = sub_names.len() as u32;
                    let name_len = raw.name.len() as u32;
                    sub_names.extend_from_slice(raw.name);
                    subdirs.push(EntryMeta {
                        name_start,
                        name_len,
                        attributes: raw.attributes,
                    });
                    if subdirs.len() >= subdir_batch {
                        flush_subdirs(&mut subdirs, &mut sub_names);
                        crate::parallelism::yield_between_batches(self.impact);
                    }
                } else {
                    let name_start = names.len() as u32;
                    let name_len = raw.name.len() as u32;
                    names.extend_from_slice(raw.name);
                    files.push(EntryMeta {
                        name_start,
                        name_len,
                        attributes: raw.attributes,
                    });
                    if files.len() >= file_batch {
                        flush_files(&mut files, &mut names);
                        crate::parallelism::yield_between_batches(self.impact);
                    }
                }
                true
            });
            flush_subdirs(&mut subdirs, &mut sub_names);
            flush_files(&mut files, &mut names);
            listed
        });
        if let Err(err) = listed {
            if err.kind() != io::ErrorKind::NotFound {
                self.sink.record(&dir.to_path_buf(), &err);
                return false;
            }
        }
        clean.load(Ordering::Relaxed) && !crate::stop::is_stop_requested()
    }

    /// Fast path for sibling subdirectories already running on their own worker
    /// thread: avoids `rayon::scope` and keeps file deletion sequential on the
    /// owning worker (zero NTFS FCB lock contention).
    ///
    /// - At shallow depth (`depth <= 1`, typical wide leaf directories such as
    ///   `node_modules` / `target`), unlink files directly from `DirListing`'s
    ///   thread-local buffer in NTFS B-tree order with zero copies.
    /// - At nested depth (`depth >= 2`, deep trees), buffer up to 16 files on
    ///   the stack so `rayon::join` can pipeline unlinking the current level's
    ///   files with idle workers stealing the nested subtree, eliminating
    ///   tail-straggler stalls.
    fn clear_dir_inline(&self, handle: &DirHandle, dir: LazyPath<'_>, depth: usize) -> bool {
        if depth <= 1 {
            return self.clear_dir_inline_direct(handle, dir, depth);
        }
        self.clear_dir_inline_pipelined(handle, dir, depth)
    }

    fn clear_dir_inline_direct(&self, handle: &DirHandle, dir: LazyPath<'_>, depth: usize) -> bool {
        crate::stop::wait_if_paused();
        if crate::stop::is_stop_requested() {
            return false;
        }
        let mut clean = true;
        let mut local_removed = 0u64;
        let mut subdirs: Vec<EntryMeta> = Vec::new();
        let mut sub_names: Vec<u16> = Vec::new();
        let mut since_check = 0u32;

        let listed = handle.for_each_entry_while(|raw| {
            since_check += 1;
            if since_check >= 64 {
                since_check = 0;
                crate::stop::wait_if_paused();
                if crate::stop::is_stop_requested() {
                    return false;
                }
                crate::parallelism::yield_between_batches(self.impact);
            }
            if raw.is_dir() && !raw.is_reparse_point() {
                let name_start = sub_names.len() as u32;
                let name_len = raw.name.len() as u32;
                sub_names.extend_from_slice(raw.name);
                subdirs.push(EntryMeta {
                    name_start,
                    name_len,
                    attributes: raw.attributes,
                });
            } else {
                let entry = EntryRef {
                    name: raw.name,
                    attributes: raw.attributes,
                };
                clean &= self.remove_counted(handle, dir, entry, &mut local_removed);
            }
            true
        });
        self.record_removed_batch(local_removed);
        if let Err(err) = listed {
            if err.kind() != io::ErrorKind::NotFound {
                self.sink.record(&dir.to_path_buf(), &err);
                return false;
            }
        }
        if crate::stop::is_stop_requested() {
            return false;
        }
        if !subdirs.is_empty() {
            clean &= self.clear_subdirs_inline(handle, dir, &subdirs, &sub_names, depth);
        }
        clean && !crate::stop::is_stop_requested()
    }

    fn clear_dir_inline_pipelined(
        &self,
        handle: &DirHandle,
        dir: LazyPath<'_>,
        depth: usize,
    ) -> bool {
        const STACK_FILES: usize = 16;
        const STACK_NAME_UNITS: usize = 512;

        crate::stop::wait_if_paused();
        if crate::stop::is_stop_requested() {
            return false;
        }
        let mut clean = true;
        let mut local_removed = 0u64;
        let mut file_meta = [EntryMeta {
            name_start: 0,
            name_len: 0,
            attributes: 0,
        }; STACK_FILES];
        let mut file_names = [0u16; STACK_NAME_UNITS];
        let mut file_count = 0usize;
        let mut file_name_len = 0usize;
        let mut subdirs: Vec<EntryMeta> = Vec::new();
        let mut sub_names: Vec<u16> = Vec::new();
        let mut since_check = 0u32;

        let listed = handle.for_each_entry_while(|raw| {
            since_check += 1;
            if since_check >= 64 {
                since_check = 0;
                crate::stop::wait_if_paused();
                if crate::stop::is_stop_requested() {
                    return false;
                }
                crate::parallelism::yield_between_batches(self.impact);
            }
            if raw.is_dir() && !raw.is_reparse_point() {
                let name_start = sub_names.len() as u32;
                let name_len = raw.name.len() as u32;
                sub_names.extend_from_slice(raw.name);
                subdirs.push(EntryMeta {
                    name_start,
                    name_len,
                    attributes: raw.attributes,
                });
            } else if file_count < STACK_FILES
                && file_name_len.saturating_add(raw.name.len()) <= STACK_NAME_UNITS
            {
                let start = file_name_len;
                let len = raw.name.len();
                file_names[start..start + len].copy_from_slice(raw.name);
                file_meta[file_count] = EntryMeta {
                    name_start: start as u32,
                    name_len: len as u32,
                    attributes: raw.attributes,
                };
                file_count += 1;
                file_name_len += len;
            } else {
                // Beyond the small stack buffer: unlink directly from
                // `DirListing`'s thread-local buffer with zero allocation.
                let entry = EntryRef {
                    name: raw.name,
                    attributes: raw.attributes,
                };
                clean &= self.remove_counted(handle, dir, entry, &mut local_removed);
            }
            true
        });
        self.record_removed_batch(local_removed);
        if let Err(err) = listed {
            if err.kind() != io::ErrorKind::NotFound {
                self.sink.record(&dir.to_path_buf(), &err);
                return false;
            }
        }
        if crate::stop::is_stop_requested() {
            return false;
        }
        let buffered_files = &file_meta[..file_count];
        let buffered_names = &file_names[..file_name_len];
        let delete_files = || {
            let mut ok = true;
            let mut removed = 0u64;
            for &meta in buffered_files {
                let start = meta.name_start as usize;
                let end = start + meta.name_len as usize;
                let entry = EntryRef {
                    name: &buffered_names[start..end],
                    attributes: meta.attributes,
                };
                ok &= self.remove_counted(handle, dir, entry, &mut removed);
            }
            self.record_removed_batch(removed);
            ok
        };
        let delete_subdirs = || self.clear_subdirs_inline(handle, dir, &subdirs, &sub_names, depth);
        if !buffered_files.is_empty() && !subdirs.is_empty() && rayon::current_num_threads() > 1 {
            let (files_ok, subs_ok) = rayon::join(delete_files, delete_subdirs);
            clean &= files_ok && subs_ok;
        } else {
            if !buffered_files.is_empty() {
                clean &= delete_files();
            }
            if !subdirs.is_empty() {
                clean &= delete_subdirs();
            }
        }
        clean && !crate::stop::is_stop_requested()
    }

    fn clear_subdirs_inline(
        &self,
        handle: &DirHandle,
        dir: LazyPath<'_>,
        subdirs: &[EntryMeta],
        sub_names: &[u16],
        depth: usize,
    ) -> bool {
        if subdirs.len() >= 2 {
            subdirs
                .par_iter()
                .map(|&meta| {
                    let start = meta.name_start as usize;
                    let end = start + meta.name_len as usize;
                    let entry = EntryRef {
                        name: &sub_names[start..end],
                        attributes: meta.attributes,
                    };
                    self.clear_subdir(handle, dir, entry, depth + 1, true)
                })
                .reduce(|| true, |a, b| a & b)
        } else {
            let mut ok = true;
            for &meta in subdirs {
                let start = meta.name_start as usize;
                let end = start + meta.name_len as usize;
                let entry = EntryRef {
                    name: &sub_names[start..end],
                    attributes: meta.attributes,
                };
                ok &= self.clear_subdir(handle, dir, entry, depth + 1, true);
            }
            ok
        }
    }

    /// Open `sub` relative to its parent's handle, empty it, then remove it.
    fn clear_subdir(
        &self,
        parent: &DirHandle,
        parent_dir: LazyPath<'_>,
        sub: EntryRef<'_>,
        depth: usize,
        parallel_siblings: bool,
    ) -> bool {
        crate::stop::wait_if_paused();
        if crate::stop::is_stop_requested() {
            return false;
        }
        let sub_path = LazyPath::Child {
            parent: &parent_dir,
            name: sub.name,
        };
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
                        self.sink.record(&sub_path.to_path_buf(), &e);
                        return false;
                    }
                }
            }
            Err(err) => {
                self.sink.record(&sub_path.to_path_buf(), &err);
                return false;
            }
        };
        let cleared = self.clear_dir(&handle, sub_path, depth, parallel_siblings);
        if !cleared {
            drop(handle);
            return false;
        }
        if has_delete_access {
            // If inline unlinking caused NTFS B-tree rebalancing to skip an
            // entry during enumeration, `delete_open_dir` returns
            // `ERROR_DIR_NOT_EMPTY` (145). Re-open a fresh listing once to
            // catch any remaining entry before giving up.
            for attempt in 0..2 {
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
                        if attempt == 0
                            && (err.raw_os_error() == Some(145)
                                || err.kind() == io::ErrorKind::DirectoryNotEmpty) =>
                    {
                        if let Ok(reopen) = parent.open_child(sub.name) {
                            let ok = self.clear_dir(&reopen, sub_path, depth, parallel_siblings);
                            drop(reopen);
                            if !ok {
                                drop(handle);
                                return false;
                            }
                            continue;
                        }
                        drop(handle);
                        self.sink.record(&sub_path.to_path_buf(), &err);
                        return false;
                    }
                    Err(err)
                        if err.kind() == io::ErrorKind::PermissionDenied
                            && !matches!(err.raw_os_error(), Some(32 | 33)) =>
                    {
                        break;
                    }
                    Err(err) => {
                        drop(handle);
                        self.sink.record(&sub_path.to_path_buf(), &err);
                        return false;
                    }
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
                        top.clean &= self.remove(handle, LazyPath::Root(dir), next.as_ref());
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
            parent.clean &= done.clean
                && self.remove(parent_handle, LazyPath::Root(parent_dir), entry.as_ref());
        }
    }

    #[inline]
    fn record_removed(&self) {
        self.record_removed_batch(1);
    }

    #[inline]
    fn record_removed_batch(&self, count: u64) {
        if count == 0 {
            return;
        }
        let prev = self.removed.fetch_add(count, Ordering::Relaxed);
        let next = prev + count;
        if let Some(cb) = self.on_progress {
            // Batch notifications: indicatif and the GUI poll anyway.
            if prev / 64 != next / 64 {
                cb(next);
            }
        }
    }

    /// Remove one entry of `parent`, incrementing `local_removed` on success
    /// instead of touching the shared atomic counter on every file.
    fn remove_counted(
        &self,
        parent: &DirHandle,
        parent_dir: LazyPath<'_>,
        entry: EntryRef<'_>,
        local_removed: &mut u64,
    ) -> bool {
        if crate::stop::is_stop_requested() {
            return false;
        }
        match self.remove_entry(parent, parent_dir, entry) {
            Ok(()) => {
                *local_removed += 1;
                true
            }
            Err(err) if err.kind() == io::ErrorKind::NotFound => true,
            Err(err)
                if err.kind() == io::ErrorKind::Interrupted && crate::stop::is_stop_requested() =>
            {
                false
            }
            Err(err) => {
                let path = parent_dir.join_wide(entry.name);
                self.sink.record(&path, &err);
                false
            }
        }
    }

    /// Remove one entry of `parent`, recording any failure. Returns `true`
    /// on success.
    fn remove(&self, parent: &DirHandle, parent_dir: LazyPath<'_>, entry: EntryRef<'_>) -> bool {
        let mut local_removed = 0u64;
        let ok = self.remove_counted(parent, parent_dir, entry, &mut local_removed);
        self.record_removed_batch(local_removed);
        ok
    }

    fn remove_entry(
        &self,
        parent: &DirHandle,
        parent_dir: LazyPath<'_>,
        entry: EntryRef<'_>,
    ) -> io::Result<()> {
        #[cfg(test)]
        if crate::delete::is_injected_failure(&parent_dir.join_wide(entry.name)) {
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
