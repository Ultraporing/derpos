# top

`top [-n frames] [-d seconds] [-s cpu|time|state]` is a live text screen, refreshed once a second (`-d`: 1 to 60 s).

- Header: uptime, number of CPUs, threads (without the idle threads) and how many run now.
- One load bar per CPU: busy against idle timer ticks since the last frame. The scheduler counts them in
  `task::charge()` (`kernel/src/task/stats.rs`): per CPU two atomics, written only by that CPU, so it costs one load and one store per tick.
- Memory: used and free heap (`mem::stats`).
- Thread list (`task::threads()`): state, kind, MLFQ level, CPU % of the last interval (100 % is one CPU), CPU time, pinned CPU, process (`threads` also shows the CPU a thread ran on last).
- Programs in the background (`run file &`), when the session may run programs.

Keys: `q` or Ctrl+C ends, `s` cycles the sorting (cpu, time, state).

`top -n 1` prints one frame without clearing the screen and ends; the first frame shows averages since boot. The regress
group `shell` uses it. The same structured API (`task::cpu_ticks`, `task::threads`, plus `process::job_stats`) feeds the desktop's Task Manager, see [taskmanager.md](taskmanager.md).
