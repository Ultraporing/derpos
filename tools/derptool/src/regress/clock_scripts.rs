//! clock_scripts: more DerpScript test files (see `SCRIPTS` in clock.rs): cutting forms, here-documents, arrays,
//! traps and the options `set -e` and `set -u`.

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
    ("C10.DS", "@trace off\necho x-should-not-print\nif cat <<< hi\n  echo never\nend\n"),
    ("C8.DS", "@trace off\necho x-should-not-print\nif cat <<EOF\nx\nEOF\n  echo never\nend\n"),
];
