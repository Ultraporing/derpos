/* What wl-clipboard runs to move the clipboard's bytes; DerpOS's test disk has no coreutils. */
#include <unistd.h>

int main(void)
{
    char piece[4096];
    ssize_t n;
    while ((n = read(0, piece, sizeof piece)) > 0)
        if (write(1, piece, (size_t)n) != n)
            return 1;
    return n < 0;
}
