//! Host tests of kernel files that use nothing of the kernel, included by path.

#[path = "../../../../kernel/src/process/winapi/wildcard.rs"]
mod wildcard;

use wildcard::matches;

mod dosoptions;
mod guest;
mod guestahci;
mod guestdisk;
mod guestfirmware;
mod guestnet;
mod guestplatform;
mod pe32;

#[test]
fn a_pattern_matches_like_the_windows_find_functions() {
    for (pattern, name, expected) in [
        ("*", "a.txt", true),
        ("*.*", "noextension", true),
        ("*.txt", "A.TXT", true),
        ("*.txt", "a.txt.bak", false),
        ("?wo.*", "two.log", true),
        ("?wo.*", "wo.log", false),
        ("save.*", "save", true),
        ("*.", "plain", true),
        ("*.", "a.txt", false),
        ("data?.bin", "data.bin", true),
        ("data?.bin", "data12.bin", false),
        ("a*b*c", "aXbYbc", true),
        ("a*b*c", "ac", false),
        ("Ärger*", "ärger.log", true),
        ("", "a", false),
    ] {
        assert_eq!(matches(pattern, name), expected, "{pattern:?} against {name:?}");
    }
}

#[test]
fn many_stars_do_not_take_forever() {
    let pattern = "*a".repeat(120) + "b";
    assert!(!matches(&pattern, &"a".repeat(255)));
}
