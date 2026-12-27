# Zap Benchmarks

Measured head-to-head on Windows 11 against Windows built-in tools (`rd /s /q`, PowerShell `Remove-Item`, `robocopy /MIR`), GNU `rm -rf` (Git for Windows / MSYS2), Node.js `fs.rmSync` (`rimraf` v5 engine), and Python `shutil.rmtree`.

All benchmarks run on **100% synthetic, disposable fixtures** generated strictly under `%TEMP%` by [benchmarks/compare_tools.ps1](../benchmarks/compare_tools.ps1).

## Test Environment

| Property | Value |
| --- | --- |
| **OS** | Windows 11 Home 10.0.26300 (NTFS) |
| **CPU** | AMD Ryzen 7 6800H (8 cores / 16 threads) |
| **RAM** | 15.3 GiB |
| **Storage** | NVMe SSD (XPG GAMMIX S70 BLADE / WD PC SN735) |
| **Zap build** | `cargo build --release --bin zap` (`--yes --no-journal`) |
| **Methodology** | Median of 3 alternating runs per tool (tool order reversed on even runs to reduce cache bias); full existence verification after every run |

---

## Summary Results (Median Wall-Clock Time, Lower Is Better, 🏆 = Winner)

| Scenario | `zap` (default) | `zap --impact fast` | `rd /s /q` | PowerShell `Remove-Item` | GNU `rm -rf` | `robocopy /MIR /MT:8` | Node.js `fs.rmSync` | Python `shutil.rmtree` | Winner |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | --- |
| **Many small files** (`node_modules`-like: 2,000 folders × 10 × 2 KB = 20,000 files, 40 MB) | 1,847 ms | 🏆 **1,723 ms** | 7,722 ms | 15,363 ms | 15,104 ms | 18,168 ms | 9,813 ms | 14,624 ms | 🏆 **`zap --impact fast`** |
| **Mixed project folder** (`target`-like: 200 folders × 50, 1–64 KB = 10,000 files, ~260 MB) | 987 ms | 🏆 **655 ms** | 4,950 ms | 6,153 ms | 3,825 ms | 10,350 ms | 4,332 ms | 9,725 ms | 🏆 **`zap --impact fast`** |
| **One huge folder** (single flat folder: 10,000 files × 2 KB = 20 MB) | 🏆 **3,352 ms** | 3,481 ms | 5,775 ms | 8,750 ms | 7,855 ms | 14,862 ms | 7,009 ms | 10,554 ms | 🏆 **`zap` (default)** |
| **Deeply nested folders** (20 levels deep: 50 trees × 20 × 10 × 1 KB = 10,000 files) | 1,704 ms | 🏆 **933 ms** | 7,808 ms | 17,694 ms | 15,472 ms | 22,291 ms | 10,421 ms | 12,768 ms | 🏆 **`zap --impact fast`** |
| **Large files** (binaries / media: 10 folders × 20 × 2 MB = 200 files, 400 MB) | 🏆 **87.9 ms** | 89.1 ms | 3,158 ms | 312.4 ms | 191.9 ms | 332.9 ms | 247.6 ms | 2,180 ms | 🏆 **`zap` (default)** |
| **Read-Only files** (`.git/objects`-like: 100 folders × 50 ReadOnly × 2 KB = 5,000 files) | 390 ms | 🏆 **306 ms** | 2,536 ms¹ | 2,612 ms | 17,126 ms | 4,704 ms | 1,938 ms | FAILED² | 🏆 **`zap --impact fast`** |

> ¹ `rd /s /q` cannot delete Read-Only files on Windows by itself; timed with `attrib -r /s /d` + `rd /s /q`.  
> ² Standard `python shutil.rmtree` failed on Read-Only files on Windows even with `onexc` under concurrent handles.

### Peak Working Set (RAM) — Read-Only 5,000-File Scenario

| Tool | Median Time | Throughput | Peak RAM | Notes |
| --- | ---: | ---: | ---: | --- |
| **`zap --impact fast`** | 🏆 **306 ms** | 🏆 **16,360 files/s** | 11.6 MiB | 🏆 Fastest |
| **`zap` (default)** | 390 ms | 12,824 files/s | 🏆 **11.1 MiB** | 🏆 Lowest RAM |
| `rd` (`attrib -r` + `rd /s /q`) | 2,536 ms | 1,972 files/s | 12.8 MiB | |
| PowerShell `Remove-Item -Force` | 2,612 ms | 1,914 files/s | **72.1 MiB** (6.5× more RAM) | |
| Node.js `fs.rmSync` | 1,938 ms | 2,580 files/s | **36.6 MiB** (3.3× more RAM) | |
| `robocopy /MIR /MT:8` | 4,704 ms | 1,063 files/s | 12.6 MiB | |
| GNU `rm -rf` | 17,126 ms | 292 files/s | 12.5 MiB | |

### Throughput (Files / Second)

| Scenario | `zap` (default) | `zap --impact fast` | `rd /s /q` | PowerShell `Remove-Item` | GNU `rm -rf` | Winner |
| --- | ---: | ---: | ---: | ---: | ---: | --- |
| **Many small files** (`node_modules`-like, 20k) | 10,826 /s | 🏆 **11,608 /s** | 2,590 /s | 1,302 /s | 1,324 /s | 🏆 **`zap --impact fast`** |
| **Mixed project folder** (`target`-like, 10k) | 10,135 /s | 🏆 **15,277 /s** | 2,020 /s | 1,625 /s | 2,615 /s | 🏆 **`zap --impact fast`** |
| **One huge folder** (flat folder, 10k) | 🏆 **2,984 /s** | 2,873 /s | 1,732 /s | 1,143 /s | 1,273 /s | 🏆 **`zap` (default)** |
| **Deeply nested folders** (20 levels, 10k) | 5,868 /s | 🏆 **10,714 /s** | 1,281 /s | 565 /s | 646 /s | 🏆 **`zap --impact fast`** |
| **Large files** (binaries / media, 200 × 2 MB = 400 MB) | 🏆 **2,275 /s** (4.55 GB/s) | 2,245 /s | 63 /s | 640 /s | 1,042 /s | 🏆 **`zap` (default)** |

### Speedup Factor (`zap --impact fast` vs Other Tools)

| Scenario | vs `rd /s /q` | vs PowerShell `Remove-Item` | vs GNU `rm -rf` | vs `robocopy /MIR` | vs Node `fs.rmSync` | vs Python `rmtree` |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| **Many small files** (`node_modules`-like) | **4.48×** | **8.92×** | **8.77×** | **10.54×** | **5.70×** | **8.49×** |
| **Mixed project folder** (`target`-like) | **7.56×** | **9.40×** | **5.84×** | **15.81×** | **6.62×** | **14.86×** |
| **One huge folder** (flat folder, `zap` default) | **1.72×** | **2.61×** | **2.34×** | **4.43×** | **2.09×** | **3.15×** |
| **Deeply nested folders** (20 levels) | **8.36×** | **18.96×** | **16.58×** | **23.88×** | **11.16×** | **13.68×** |
| **Large files** (400 MB, `zap` default) | **35.9×** | **3.55×** | **2.18×** | **3.79×** | **2.82×** | **24.8×** |
| **Read-Only files** (`.git/objects`-like, 5,000 files) | **8.29×** | **8.55×** | **56.0×** | **15.4×** | **6.34×** | *(failed)* |

---

## End-to-End Release Stability Suite (`benchmarks/stability_check.ps1`)

All 8 checks pass on the release `zap.exe` binary (total runtime 3.6 s, zero leaks):

| Check | Result | Measured Detail |
| --- | --- | --- |
| Long paths (> 300 chars, beyond `MAX_PATH` 260) | **PASS** | 475-char nested path deleted in 103 ms |
| Unicode + Cyrillic + CJK + spaces + Read-Only | **PASS** | Deleted cleanly in 55 ms |
| NTFS Junction safety | **PASS** | Junction unlinked in 82 ms; target canary 100% intact |
| Locked file partial-success honesty | **PASS** | 50/51 deleted, exit code 1, valid single JSON report |
| Drive root & `C:\Windows` refusal | **PASS** | Both refused with `PROTECTED_PATH` (exit code 3) |
| AI-Agent guardrails (`--max-files`, `--expect-plan`) | **PASS** | `LIMIT_EXCEEDED` + `PLAN_MISMATCH` + matching `plan_digest` verified |
| `--contents-only` & `--prune-empty` | **PASS** | Root folder preserved, emptied subdirs pruned |
| 20 consecutive rapid create→delete cycles (200 files/cycle) | **PASS** | 20/20 passed; avg 56.3 ms, max 64.0 ms (zero variance spikes or leaks) |

---

## Comparison Against Specialized Fast Deleters (`rmz`, `FastCopy`, `Bun`)

Head-to-head median of 3 alternating runs on the same Windows 11 NVMe machine (portable `rmz 3.3.0`, `FastCopy 5.12.1` CLI `fcp.exe /cmd=delete /no_confirm_del /force_close`, and `Bun` Zig `fs.rmSync`):

| Scenario | `zap` (default) | `zap --impact fast` (`release-optimized`)¹ | `rmz` 3.3.0 (Rust) | `FastCopy` 5.12.1 (C++) | `Bun` (`fs.rmSync`) | Winner |
| --- | ---: | ---: | ---: | ---: | ---: | --- |
| **Many small files** (`node_modules`-like: 20,000 files, 2,000 folders) | 1,711 ms (11.1 MiB) | 1,345 ms (11.6 MiB) | 🏆 **1,326 ms** (11.2 MiB) | 4,517 ms (23.4 MiB) | 8,433 ms (52.6 MiB) | 🏆 **`rmz`** (+1.5%, near tie) |
| **Mixed project folder** (`target`-like: 10,000 files, 200 folders) | 782 ms (12.4 MiB) | 522 ms (11.2 MiB) | 🏆 **508 ms** (11.2 MiB) | 1,519 ms (23.1 MiB) | 2,596 ms (54.0 MiB) | 🏆 **`rmz`** (+2.8%, near tie) |
| **One huge folder** (single flat folder: 10,000 files) | 1,661 ms (12.1 MiB) | 🏆 **1,483 ms** (11.2 MiB) | 1,583 ms (10.3 MiB) | 1,953 ms (23.6 MiB) | 2,412 ms (54.0 MiB) | 🏆 **`zap --impact fast`** (+6.3% vs `rmz`) |
| **Deeply nested folders** (20 levels deep: 10,000 files) | 830 ms (11.3 MiB) | 638 ms (12.2 MiB) | 🏆 **584 ms** (16.4 MiB) | 2,250 ms (22.9 MiB) | 3,617 ms (52.6 MiB) | 🏆 **`rmz`** (`zap` uses 26% less RAM) |
| **Read-Only files** (`.git/objects`-like: 5,000 read-only files) | 366 ms (11.1 MiB) | 🏆 **285 ms** (11.1 MiB) | 341 ms (10.8 MiB) | 1,578 ms (22.4 MiB) | 2,090 ms (52.6 MiB) | 🏆 **`zap --impact fast`** (+16.5% vs `rmz`) |

**Takeaways:**
- **Faster than `FastCopy 5.12.1` in every scenario** (**1.3×–5.5× faster**, and **2.9×–5.5× faster** on multi-folder and Read-Only trees) at **half the peak RAM** (~11.5 MiB vs ~23 MiB).
- **Faster than `Bun` in every scenario** (**1.6×–7.3× faster**) at **4.5× lower peak RAM** (~11.5 MiB vs ~53 MiB).
- **Beats `rmz 3.3.0` on Single flat folder (+6.3%: 1,483 ms vs 1,583 ms) and Read-Only `.git/objects` (+16.5%: 285 ms vs 341 ms), and is within 1.5%–2.8% on `node_modules` (1,345 ms vs 1,326 ms) and `target` (522 ms vs 508 ms)** — while using **26% less RAM on deep trees** (12.2 MiB vs 16.4 MiB) and **2.5× less RAM on startup** (4.1 MiB vs 10.1 MiB).
- **Engine optimizations behind these numbers:** `release-optimized` (fat LTO, `codegen-units = 1`), zero-allocation `LazyPath` traversal, direct `ntdll::NtQueryDirectoryFile(FileDirectoryInformation)` + `NtQueryInformationFile(FileAttributeTagInformation)`, skipping `FILE_OPEN_FOR_BACKUP_INTENT` on regular files (with automatic `STATUS_ACCESS_DENIED` fallback for elevated runs), L1-resident 8 KiB `DirListing` buffers for small directories, async 64-file `rayon::scope` streaming with preallocated batch buffers and backpressure for large flat folders, and `depth >= 2` `rayon::join` pipelining in `clear_dir_inline` — while preserving full handle-relative anti-TOCTOU verification, protected-path guards, Explorer/GUI integration, Lock Inspector, and AI-agent JSON/MCP.
- **Measured thread scaling:** `Impact::Balanced` = 4 threads (`BELOW_NORMAL_PRIORITY_CLASS`, caps to 2 threads when free RAM ≤ 10%) and `Impact::Fast` = up to 16 threads (only caps to 2 threads under critical OOM pressure ≤ 5% free RAM).

> ¹ Measured with `cargo build --profile release-optimized --bin zap` (median of 5 alternating-order runs + warmup against `rmz 3.3.0` in `%TEMP%`, reversing tool order on every iteration to eliminate SSD/cache order bias).

---

## Special Modes & Internal Optimizations

| Scenario | Result | Notes |
| --- | --- | --- |
| **`--instant-vacate`** (20,000 files, 2,000 dirs) | **< 1 ms** to free path (2,800 ms total cleanup) | Atomically renames directory on the same NTFS volume via `MoveFileExW` so `npm install`, `cargo build`, or `git checkout` can reuse the path immediately |
| **Bulk multi-dir explicit list** (`--stdin0`, 200 dirs × 20 files = 4,000 paths) | **358.6 ms** (11,154 files/s) | **2.30× faster (+56.5%)** than pre-optimization Zap (823.5 ms) after parallelizing cross-directory batches with `< 64` files per parent |
| **Filtered `--older-than 1s`** (5,000 files in 50 dirs) | **1,133.6 ms** | **+5.2% faster** than per-file `metadata()` because `LastWriteTime` is read directly from `FILE_FULL_DIR_INFO` / `WIN32_FIND_DATAW` (lazily converted only when date filters are active) |

---

## Why Zap Is Faster (and Where NTFS Limits Apply)

1. **Handle-relative NT APIs + POSIX delete (`FileDispositionInfoEx`)**: Zap opens child entries relative to their parent `DirHandle` and unlinks them with `FILE_DISPOSITION_FLAG_DELETE | FILE_DISPOSITION_FLAG_POSIX_SEMANTICS | FILE_DISPOSITION_FLAG_IGNORE_READONLY_ATTRIBUTE` — avoiding path reparsing, separate `SetFileAttributes` calls on read-only files, and symlink/junction TOCTOU races.
2. **NTFS FCB-aware directory parallelism**: On NTFS, each directory has a single per-directory index B-tree lock (FCB). When deleting multi-directory trees (`node_modules`, `target`, deep hierarchies), Zap assigns sibling directories to different worker threads (`parallel_siblings`) and keeps moderate file batches inside each sibling sequential on the owning thread so threads do not contend on the same NTFS directory lock.
3. **Single huge flat folder**: Because all 10,000 files live under one NTFS directory lock, single-folder throughput caps around ~3,000 files/s regardless of thread count (`zap` default at 4 threads matches or beats 8 threads), while still outperforming `rd /s /q` (1.72×), GNU `rm -rf` (2.34×), and PowerShell `Remove-Item` (2.61×).
4. **Why `balanced` stays at 4 threads**: Testing 6 threads on `balanced` gained ~8% on 2,000 small folders but regressed single large flat folders and 20×1,000 trees by ~35% due to NTFS directory lock contention. Use `--impact fast` when you want maximum throughput on multi-directory build trees.

---

## Reproducing Locally

```powershell
cargo build --release --bin zap
powershell -NoProfile -ExecutionPolicy Bypass -File .\benchmarks\compare_tools.ps1 -Runs 3
```

The script only creates and removes files inside a fresh `%TEMP%\zap-bench-suite-<random>` directory and deletes that folder in its `finally` block.
