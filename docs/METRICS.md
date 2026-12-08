# Metric definitions (draft v0.1)

Every number `manager` shows has one definition, stated here and in a tooltip. Unknown means
unknown: never show zero for a value we could not read. Where OSes differ, say so in the UI.

## Identity, time and units

- A process is identified by **(pid, start_time)**. A bare PID is never used for selection or
  actions: PIDs get recycled. `start_time` is a Unix timestamp in milliseconds where the OS gives
  one, otherwise a monotonic tick count qualified by boot time.
- Deltas are computed between consecutive snapshots for the same identity. The first sample has
  no rates: show `—` with reason `NotYetSampled`.
- Rates are bytes/second or seconds/second. CPU percentages are a fraction of a *wall-clock*
  interval, not of scheduler ticks, so sleep/resume and VM pauses must be detected and the sample
  discarded or flagged.
- Sizes use binary units (KiB, MiB, GiB) with the unit shown. Percentages are 0–100 unless the
  column explicitly says otherwise.

## `Unavailable(Reason)`

`Metric<T>` is either `Value(T)` or `Unavailable(Reason)`. Reasons: `NotYetSampled`,
`AccessDenied`, `NotSupported`, `Exited`, `TimedOut`, `Unknown`. The UI renders `—` plus the
reason on hover; CSV/JSON export keeps the reason as text. In sums, an unavailable metric never
silently becomes zero — the sum itself is unavailable unless the UI explicitly labels a partial
sum.

## Column definitions

| Column | Definition | Windows source | Linux source | macOS source |
|--------|------------|----------------|--------------|--------------|
| CPU % (default) | `100 × Δ(user+kernel time) / (Δ wall seconds × logical CPUs)`. 100% = whole machine. | `SYSTEM_PROCESS_INFORMATION` kernel/user times; verify current Win11 convention `[S2][S3]` | `Δ(utime+stime)/clock_ticks`, divided by `Δ wall × CPUs` | `proc_pid_rusage` times converted with `mach_timebase_info` |
| CPU % (per-core switch) | Same numerator, 100% = one core. Multiply the default by logical CPU count. | derived | derived | derived |
| CPU Utility (Windows only) | Frequency-scaled utilisation, may exceed 100%; **never** mixed with CPU % in a sum. | `Processor Utility` PDH counter; verify per-process availability | n/a | n/a |
| CPU time | Kernel + user time since start, in seconds. | process times | `utime+stime` | user+system, Mach timebase |
| Age | `now − start_time`. | FILETIME → Unix | boot time + `starttime` ticks | BSD start time |
| Memory (headline) | Private working set (Win), RSS or PSS when available (Linux), physical footprint (macOS). Label which. | working set / private bytes | `VmRSS`; PSS lazily from `smaps_rollup` | `phys_footprint` |
| Working set / RSS | Resident pages. | working set | `statm` resident × page size | resident size |
| Private | Pages not shareable with other processes. | private working set | `smaps_rollup` Private_* (lazy) | footprint components |
| Virtual size | Address space reserved. | virtual size | `VmSize` | virtual size |
| Commit / swap | Committed bytes / swapped-out pages. | commit charge | `VmSwap` | compressed + swapped |
| Disk read/write | Bytes transferred by the process, **including cached I/O** — not physical disk traffic. | process I/O counters | `/proc/<pid>/io` `rchar`/`wchar` (all I/O) vs `read_bytes`/`write_bytes` (storage); show storage, expose both | `ri_diskio_bytesread/written` |
| Threads | Thread count. | thread count | `num_threads` | thread count |
| Handles / FDs | Handle count / open file descriptors. | handle count | `/proc/<pid>/fd` count (permission-limited) | descriptor count |
| Status | Running / Suspended / D (uninterruptible) / Zombie / Not responding. | state + hung-window check | `R S D T Z` | state where available |
| Network (per process) | Not available cheaply on any OS; show unavailable unless a specific source is enabled. | ETW 💭 | packet capture/eBPF 💭 | limited |
| Network (per adapter) | 64-bit interface counters, rx/tx bytes per second. | `GetIfEntry2` | `/proc/net/dev` | interface-list sysctl (not `getifaddrs`, whose counters wrap) |
| GPU | Utilisation and memory where the driver reports it; otherwise unavailable. | PDH GPU Engine / GPU Process Memory (verify) | vendor sysfs | limited |

## CPU ledger

For each tick and selectable window, the lines must add up:

```
busy      = non-idle CPU time across all logical CPUs
attributed = Σ Δ per-process CPU time
unattributed = busy − attributed  (kernel, interrupts/DPC, short-lived processes, sampling skew)
```

On Linux, busy = user + nice + system + irq + softirq + steal; guest is already included in user,
so do not add it again (verify against `proc(5)`). On Windows, include interrupt and DPC; on
macOS, user + system (+ nice). `unattributed` is shown explicitly, never hidden or spread over
processes. Negative remainders clamp to zero with a note. Property test: `attributed +
unattributed == busy` within rounding for fake and fixture snapshots.

## Memory health

One word plus its source, because the three OSes measure different things:

- Windows: derived from available memory, commit ratio and hard faults by documented thresholds
  (no OS-native gauge).
- Linux: PSI memory stall averages when available, otherwise `MemAvailable` ratio and swap activity.
- macOS: `kern.memorystatus_vm_pressure_level` (normal / warning / critical; verify values).

Show the underlying numbers on hover and name the source in the tooltip. "Used memory" alone is
not a health signal; the sum of process memory is not expected to equal system in-use memory.

## Display smoothing

The GUI applies an exponential moving average to CPU percentages for display: 65% of the previous
painted value plus 35% of the newest sample. This keeps numbers and sort order from jumping every
tick. The CLI, snapshots and exports always report the raw sampler values, and the status line
labels the smoothed figure as `CPU`. Set `cpu_pct` raw in `manager stats` for the unsmoothed value.

## Lifecycle and trust notes

- Processes that start and exit between ticks are invisible to sampling. A churn counter (Linux
  `/proc/stat` `processes` line, where available) and the CPU ledger remainder account for them.
- Recently-exited rows keep their last-known stats briefly; exit codes only when we held a handle
  or launched the process ourselves.
- Process text (name, path, command line, window title) is untrusted: cap length, escape control
  and bidi characters, decode lossily for display but preserve raw bytes for exact copy.
- "Why is it running?" and "Why can't I kill this?" use facts with confidence labels
  (confirmed / likely / unknown). A guess is never presented as a fact.
