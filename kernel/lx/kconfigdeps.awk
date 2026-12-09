# Prints what a Kconfig entry (variable sym) needs: its `depends on` lines and the `if` blocks around it.
/^[ \t]*if[ \t]/ { sub(/^[ \t]*if[ \t]+/, ""); stack[++depth] = $0; next }
/^[ \t]*endif/ { if (depth > 0) depth--; next }
/^(config|menuconfig)[ \t]+/ {
    if (found) exit
    if ($2 == sym) { found = 1; for (i = 1; i <= depth; i++) print stack[i] }
    next
}
found && /^[ \t]*depends on/ { sub(/^[ \t]*depends on[ \t]+/, ""); print }
