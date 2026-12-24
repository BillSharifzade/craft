# Measured results

24 December 2026, release build, Intel Core i7-13620H, NVMe disk with btrfs,
Linux 7.3.9-zen1. Repeat with `cargo bench --bench budgets`, which fails when a
budget is broken. The program runs in a pseudo-terminal, so the drawing time of
the terminal itself is not included. Two runs; the slower value is shown.

| Budget | Limit | Measured |
| --- | --- | --- |
| First frame, craft evicted from memory (median of 40) | 20 ms | 2.8 ms |
| Key to screen, p99, typing in 40 KB / 1 MB of Rust | 16 ms | 0.7 / 0.9 ms |
| Key to screen, p99, paging through 40 KB / 1 MB | 16 ms | 0.9 / 0.9 ms |
| Open 1 MB, text on screen (worst of 20) | 100 ms | 6.0 ms |
| Open 1 MB, colours on screen (worst of 20) | 100 ms | 31.5 ms |
| CPU time in 5 idle seconds | 0 | 0 ms |
| Memory with 5 files open | 60 MB | 13.1 MB |
| 100,000 entries, key to screen while files appear (p99 / worst) | responsive | 3.4 / 5.0 ms |
| 100 MB file, worst key while it opens | no freeze | 1.0 ms |
| 100 MB file, key to screen (p99) | 16 ms | 0.7 ms |

For information: the names of 100,000 entries are on screen after 32 ms, a
100 MB file after 120 ms, and that file takes 120 MB of memory.

"Evicted" means that the program's own file has to come from the disk again.
System libraries and the disk's own cache stay warm, so the first start after
switching the computer on is slower than this.

## Start compared with other editors

Time from starting the program until the text of a 200-line file is on screen,
median of 40 starts, first / second run.

| Editor | Evicted from memory | In memory |
| --- | --- | --- |
| nano 9.4 | 2.2 / 2.6 ms | 1.5 / 2.3 ms |
| craft 0.1.0 | 2.6 / 2.8 ms | 1.7 / 2.0 ms |
| micro 2.0.15 | 11.8 / 12.9 ms | 10.0 / 11.0 ms |
| vim 9.2 | 15.6 / 17.6 ms | 11.9 / 14.6 ms |

About 1 ms of each is the cost of starting any program at all.

## Fuzzing

| Target | Inputs | Result |
| --- | --- | --- |
| `load` | 411,000 | nothing found |
| `highlight` | 513,000 after the last fix | one leak of 1 KB in the SQL grammar, see `fuzz/leaks.txt` |

Repeat with `cargo fuzz run load` and
`LSAN_OPTIONS=suppressions=fuzz/leaks.txt cargo fuzz run highlight`. On a stable
toolchain, also set `RUSTC_BOOTSTRAP=1`.
