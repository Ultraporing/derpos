/* Reference program for macOS behaviour: calls the kernel directly, without
   libc, the way a future DerpOS interop test would observe it. x86-64 only. */
static long sys3(long number, long a, long b, long c) {
    long result;
    unsigned char failed;
    __asm__ volatile("syscall; setc %1"
                     : "=a"(result), "=q"(failed)
                     : "a"(number), "D"(a), "S"(b), "d"(c)
                     : "rcx", "r11", "memory");
    return failed ? -result : result; /* carry set: result is errno */
}

#define SYS_write 0x2000004 /* BSD class 2 */

int main(void) {
    static const char text[] = "write via syscall\n";
    long written = sys3(SYS_write, 1, (long)text, sizeof text - 1);
    long bad = sys3(SYS_write, -1, (long)text, 1);
    return written == sizeof text - 1 && bad == -9 /* EBADF */ ? 0 : 1;
}
