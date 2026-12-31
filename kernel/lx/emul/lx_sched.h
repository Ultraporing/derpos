// Between the files of the emulation layer that make up its threads: tasks (sched.c), kernel threads (kthread.c), work
// queues (workqueue.c), timers (timer.c), interrupts and bottom halves (irq.c).
//
// Linux is built for one processor without preemption. DerpOS's lock around the module code is that processor: its
// holder runs until it sleeps (schedule, a mutex, a completion, msleep), so spinlocks, atomics and RCU readers need
// nothing, and whatever only one processor at a time may do in Linux is safe here.
#pragma once

#include <linux/types.h>

struct task_struct;

extern struct task_struct *derp_current_task __asm__("current_task");

struct task_struct *lx_task_new(const char *name); // NULL: no memory
void lx_task_free(struct task_struct *task);
void lx_task_run(struct task_struct *task); // this thread runs as `task` from here on
void lx_tick(void);                         // brings jiffies up to date
void lx_sleep_us(unsigned long microseconds); // sleeps, woken or not
void lx_irq_wait(unsigned long seen, unsigned long microseconds);

void lx_softirq_start(void);
void lx_softirq_raise(void); // there is work for the bottom halves

void lx_timers_run(void);
unsigned long lx_timers_next_us(void); // until the earliest timer is due, ~0UL: none
void lx_irq_work_run(void);
void lx_bh_run(void); // the work of the bottom half queues
void lx_tasklets_run(void);
void lx_irq_msi(unsigned int irq); // this interrupt raises itself: it need not be polled for
void lx_irq_msix(unsigned int irq);
