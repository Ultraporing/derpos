//! clock_scripts: more DerpScript test files (see `SCRIPTS` in clock.rs): cutting forms, here-documents, arrays,
//! traps, the options `set -e` and `set -u`, lists (`$@`), `[[ ]]` with `&&` and `||`, and scripts of other systems.

/// Name on the stick, text.
pub const MORE_SCRIPTS: &[(&str, &str)] = &[
    (
        "C4.DS",
        "@trace off\nset P=a/b/file.tar.gz\necho ${P#*/} ${P##*/} ${P%.*} ${P%%.*} ${P%x} ${P#a}\n\
         set NAME=Derp\ncat <<EOF\nhello $NAME don't\n  indented\nEOF\ncat <<'EOF'\nraw $NAME\nEOF\n\
         sort <<EOF\npear\napple\nEOF\ngrep -c a <<< \"banana a\"\ncat <<< 'lit $NAME'\ncat <<< \"is $NAME\"\n\
         set A=(one \"two words\" three)\necho ${#A[@]} ${A[1]} ${A[@]}\nset A[4]=five\n\
         echo ${#A[@]} [${A[3]}] ${A[4]} ${#A[1]}\nset I=2\necho ${A[I]} ${A[I+1]}x\nunset A\necho [${A[0]}] ${#A[@]}\n",
    ),
    (
        "C5.DS",
        "@trace off\ntrap 'echo bye $?' EXIT\ntrap 'echo err-seen' ERR\nset +e\nfalse\necho continued $?\n\
         [[ abc != a* ]]\necho m2 $?\nset -e\n[[ abc == a*c ]]\necho m1 $?\nset -u\n-echo $NOPE-x\n\
         echo after-unset $?\nset +u\necho [$NOPE]\nfalse\necho never\n",
    ),
    ("C6.DS", "@trace off\necho x-should-not-print\ncat <<EOF\nabc\n"),
    (
        "C7.DS",
        "@trace off\n-set A[70]=x\n-echo <<< hi\n-trap 'echo' SIGINT\n-set A=(1 2 3)\nset P=abc\n\
         echo ${P%x}-${P#abcd}-${P%%c}\necho ok-end\n",
    ),
    (
        "C9.DS",
        "@trace off\ntrap 'echo err-trap' ERR\n-false\necho after-ignored\nset +e\nfalse\n[[ $V == x ]]\necho e1 $?\n[[ $V != x ]]\necho e2 $?\n\
         set A=abc\n[[ $A == \"a*\" ]]\necho q1 $?\n[[ $A == a* ]]\necho q2 $?\n[[ \"$A\" == \"a*\" ]]\necho q3 $?\n[[ \"$A\" == \"a\"* ]]\necho q4 $?\n[[ $A == \"*\"c ]]\necho q5 $?\n\
         trap 'echo once-told' ERR\nfunction f\n  false\nend\nf\nset -e\n\
         trap 'exit 7' ERR\nfalse\necho never\n",
    ),
    (
        "D1.DS",
        "@trace off\nfunction show\n  echo \"n=$# 1=[$1] 2=[$2]\"\nend\nfunction many\n  echo twelfth $12 of ${#@}\nend\n\
         show $@\nshow \"$@\"\nshow pre\"$@\"post\nfor x in \"$@\"\n  echo \"item [$x]\"\nend\n\
         set A=(one \"two words\" \"it's\")\nfor x in ${A[@]}\n  echo \"el [$x]\"\nend\n\
         set B=(zero \"${A[@]}\" four)\necho ${#B[@]} ${B[2]}\nset J=\"${A[@]}\"\necho len ${#J}\n\
         set E=()\nshow \"${E[@]}\"\nmany 1 2 3 4 5 6 7 8 9 10 11 zz\necho \"after [$12] it's $1\"\n\
         cat <<EOF\ndoc ${A[@]}\nEOF\nshift\necho \"left $# $1\"\nshift 2\necho \"left $# $1\"\n-shift 5\necho st=$?\n\
         unset A\nunset B\nunset E\n",
    ),
    (
        "D2.DS",
        "@trace off\nset +e\nset V=abc\n[[ $V == a* && $V == *c ]]\necho r1=$?\n[[ $V == x || $V == y ]]\necho r2=$?\n\
         [[ $V == x && $V == y || $V == abc ]]\necho r3=$?\n[[ ! ( $V == x || 3 -gt 2 ) ]]\necho r4=$?\n\
         [[ $V == \"&&\" || -n $NOPE ]]\necho r5=$?\n[[ \"*b\" == [a\"*\"]b ]]\necho r6=$?\n\
         [[ ab == a[\"*\"c] ]]\necho r7=$?\n[[ \"a]\" == a[\"]\"x] ]]\necho r8=$?\n\
         [[ \"a || b\" == *\"||\"* ]]\necho r9=$?\n[[ ( a == a ]]\necho r10=$?\n",
    ),
    (
        "D3.DS",
        "@trace off\nunset N\nset X=1\n$(( X += 4 ))\necho X=$X\nif $(( X > 4 ))\n  echo big\nend\n\
         while $(( X-- ))\n  $(( N++ ))\nend\necho N=$N X=$X\n$(( 1 / 0 ))\necho never\n",
    ),
    ("I.SH", "#!/MUSL.ELF size\nnot a command\n"),
    ("J.SH", "#!/nothing/sh\n"),
    ("K.SH", "echo no interpreter line\n"),
    ("C10.DS", "@trace off\necho x-should-not-print\nif cat <<< hi\n  echo never\nend\n"),
    ("C8.DS", "@trace off\necho x-should-not-print\nif cat <<EOF\nx\nEOF\n  echo never\nend\n"),
];
