// Wait queues, simple wait queues and completions are Linux's own (kernel/sched), on sched.c. Their scheduler header
// is left out: it declares the whole scheduler, and they need two flags of it.
#define _KERNEL_SCHED_SCHED_H
#include <linux/sched.h>
#include <linux/sched/signal.h>
#include <linux/sched/debug.h>
#include <linux/completion.h>
#include <linux/wait.h>
#include <linux/swait.h>
#include <linux/kthread.h>
#include <linux/poll.h>
#define WF_SYNC 0x10
#define WF_CURRENT_CPU 0x40
#define try_to_wake_up(task, state, flags) wake_up_state(task, state)

#include "kernel/sched/wait.c"
#include "kernel/sched/swait.c"
#include "kernel/sched/completion.c"
#include "kernel/sched/wait_bit.c"
