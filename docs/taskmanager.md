# Task Manager

The desktop's graphical process and performance viewer (#52). Open it from the start menu ("Task Manager", the
first entry) or with **Ctrl+Shift+Esc** anywhere on the desktop, also while a program in a window has the keys.
Like every window of the start menu it needs a session (login). The code is in `kernel/src/gui/taskmgr/`.

| Processes | Performance |
|---|---|
| ![Task Manager, tab Processes: two background programs and the kernel](screenshots/taskmgr-processes.png) | ![Task Manager, tab Performance: CPU total and per CPU, memory, disk and network graphs](screenshots/taskmgr-performance.png) |

## Processes

A table of the programs of the desktop's console (the ones `ps` lists and `kill` can end: started with `run`, in
the background or in a terminal window, and programs with a window) and one row for the kernel, which stays at the
end:

| Column | Meaning |
|---|---|
| Name | the program file as it was started; `DerpOS kernel` for the kernel's own threads |
| PID | the number of `ps` and `kill`; 0 for the kernel |
| Owner | the console (`tty1`), the terminal window that runs it (`term2`) and the user of the session |
| CPU | share of all CPUs in the last second (100% = every CPU busy) |
| Memory | pages the program's processes hold (with page tables); for the kernel the used heap without the programs' |
| Threads | threads that have not ended, over all processes of the program (fork children too) |
| State | the most active state of its threads: running, ready, waiting, sleeping; `starting` while it loads |

- A click on a column header sorts by it (numbers start with the largest), a second click turns the order round.
- Click a row to select it; Up, Down, Home, End, Page Up and Page Down move the selection; the mouse wheel and the
  scroll bar scroll the list.
- **End task** (the button, the Del key, or End task in the right-click menu) asks first ("End musl.elf (PID 1)?";
  Enter or the button confirms, Esc cancels). Ending is `kill`: the program is asked to end like with Ctrl+C. The
  rights are those of `kill`: the session must be allowed to run programs (checked again when the question is
  answered), only programs of the desktop's own console are listed, and the kernel's row cannot be ended (a message
  says so).
- **Properties** in the right-click menu shows everything the table knows of the program in a message box.

## Performance

Graphs of the last 60 seconds, the newest value at the right edge:

- CPU total and one graph per CPU (busy against idle timer ticks, the counters `top` uses).
- Memory: used part of the heap, with used and free bytes.
- Disk: bytes read and written per second, counted behind the disk cache, so only what the devices really moved.
- Network: bytes received and sent per second by the network card (e1000, virtio-net, Linux drivers).

CPU and memory go from 0 to 100%; the rates scale to the largest value in the window (at least 64 KiB/s). Tab
switches between the two tabs.

## Cost

The numbers are taken once a second, and only while the Task Manager is open (also when minimised, so the graphs
go on): the per-CPU tick counters and the disk and network byte counters are atomics (one relaxed add per disk
request or network frame), the thread list takes the run queue locks once (`task::threads`, like `top`), the
program list (`process::job_stats`) the job list and each program's process table briefly. A program's memory is
an atomic its process updates when it takes a page. Nothing is counted for the Task Manager while it is closed.

## Tests

The regress group `gui-taskmgr` starts `musl.elf sleep 60 &` in a terminal, opens the Task Manager with
Ctrl+Shift+Esc, finds the program in the table (trace line `gui: taskmgr rows: ...`), checks that the kernel's row
refuses, sorts by CPU, ends the program with Del and Enter, checks that it leaves the table and that `ps` shows it as
done after the window is closed, and counts the grid and CPU line colors of the Performance tab in a screenshot.
