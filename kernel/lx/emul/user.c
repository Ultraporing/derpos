// A program's memory, for the drivers it calls into (/dev/dri). Module code runs on tables that do not have the
// program's pages, so every access goes through DerpOS (dk_copy_in, dk_copy_out), which checks the range against
// what the calling program has. A thread without a program gets EFAULT. No driver may dereference a user pointer.
#include <linux/slab.h>
#include <linux/string.h>
#include <linux/uaccess.h>
#include "derp.h"
#include "lx_sched.h"

// the call may give the processor away while it waits for the program's lock: `current` is ours again afterwards
static unsigned long across(void *to, const void *from, unsigned long length, bool out)
{
	struct task_struct *me = derp_current_task;
	int count = __preempt_count;
	// as Linux: code that disabled page faults (or is atomic) may hold what the fault handler takes
	unsigned int fault = !faulthandler_disabled();
	unsigned long left;

	left = out ? dk_copy_out(lx_user_mm(), (unsigned long)to, from, length, fault)
		   : dk_copy_in(lx_user_mm(), to, (unsigned long)from, length, fault);
	derp_current_task = me;
	__preempt_count = count;
	return left;
}

unsigned long _copy_from_user(void *to, const void __user *from, unsigned long n)
{
	unsigned long left = across(to, (const void __force *)from, n, false);

	if (left)
		memset(to + n - left, 0, left); // as Linux: no stale bytes
	return left;
}

unsigned long _copy_to_user(void __user *to, const void *from, unsigned long n)
{
	return across((void __force *)to, from, n, true);
}

static void *copy_of(const void __user *from, size_t length, size_t extra)
{
	char *memory = kvmalloc(length + extra, GFP_KERNEL);

	if (!memory)
		return ERR_PTR(-ENOMEM);
	if (_copy_from_user(memory, from, length)) {
		kvfree(memory);
		return ERR_PTR(-EFAULT);
	}
	if (extra)
		memory[length] = 0;
	return memory;
}

void *memdup_user(const void __user *from, size_t length)
{
	return copy_of(from, length, 0);
}

void *vmemdup_user(const void __user *from, size_t length)
{
	return copy_of(from, length, 0);
}

void *memdup_user_nul(const void __user *from, size_t length)
{
	return length >= INT_MAX ? ERR_PTR(-ENOMEM) : copy_of(from, length, 1);
}

long strncpy_from_user(char *to, const char __user *from, long count)
{
	long done;

	// a byte at a time: nothing may be read past the NUL, which may end the program's memory
	for (done = 0; done < count; done++) {
		if (_copy_from_user(to + done, from + done, 1))
			return -EFAULT;
		if (!to[done])
			break;
	}
	return done;
}

char *strndup_user(const char __user *text, long length)
{
	long size = 0;
	char one;

	while (size < length) {
		if (_copy_from_user(&one, text + size, 1))
			return ERR_PTR(-EFAULT);
		size++;
		if (!one)
			break;
	}
	if (size == 0 || size > length || one)
		return ERR_PTR(-EINVAL);
	return memdup_user(text, size);
}

// ---- get_user and put_user: x86's own calling convention (arch/x86/lib/getuser.S). Only the named registers may
// change: get takes the address in rax and returns the error in rax and the value in rdx; put takes the value in rax
// and the address in rcx and returns the error in ecx (rbx may change).
long lx_get_user(u64 *value, const void __user *from, unsigned long size)
{
	*value = 0;
	return _copy_from_user(value, from, size) ? -EFAULT : 0;
}

long lx_put_user(u64 value, void __user *to, unsigned long size)
{
	return _copy_to_user(to, &value, size) ? -EFAULT : 0;
}

#define GET_USER(size)                                                                    \
	asm(".pushsection .text\n.globl __get_user_" #size "\n__get_user_" #size ":\n"       \
	    "push %rcx\npush %rsi\npush %rdi\npush %r8\npush %r9\npush %r10\npush %r11\n"    \
	    "sub $8, %rsp\nmov %rsp, %rdi\nmov %rax, %rsi\nmov $" #size ", %edx\n"          \
	    "call lx_get_user\npop %rdx\n"                                                   \
	    "pop %r11\npop %r10\npop %r9\npop %r8\npop %rdi\npop %rsi\npop %rcx\nret\n"     \
	    ".popsection\n")
#define PUT_USER(size)                                                                    \
	asm(".pushsection .text\n.globl __put_user_" #size "\n__put_user_" #size ":\n"       \
	    "push %rax\npush %rdx\npush %rsi\npush %rdi\npush %r8\npush %r9\npush %r10\n"    \
	    "push %r11\nmov %rax, %rdi\nmov %rcx, %rsi\nmov $" #size ", %edx\n"             \
	    "call lx_put_user\nmov %eax, %ecx\n"                                             \
	    "pop %r11\npop %r10\npop %r9\npop %r8\npop %rdi\npop %rsi\npop %rdx\npop %rax\nret\n" \
	    ".popsection\n")
GET_USER(1);
GET_USER(2);
GET_USER(4);
GET_USER(8);
PUT_USER(1);
PUT_USER(2);
PUT_USER(4);
PUT_USER(8);
// `__get_user` and `__put_user`, whose caller has checked the range: every copy is checked here all the same
#define NOCHECK(way, size)                                                                           \
	asm(".globl __" way "_user_nocheck_" #size "\n.set __" way "_user_nocheck_" #size ", __" way \
	    "_user_" #size "\n")
NOCHECK("get", 1);
NOCHECK("get", 2);
NOCHECK("get", 4);
NOCHECK("get", 8);
NOCHECK("put", 1);
NOCHECK("put", 2);
NOCHECK("put", 4);
NOCHECK("put", 8);
