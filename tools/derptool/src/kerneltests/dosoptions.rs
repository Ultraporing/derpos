//! The options of the `dos` command.

extern crate alloc;

#[path = "../../../../kernel/src/shellcmd/dosopts.rs"]
mod dosopts;

use dosopts::Options;

fn words(line: &str) -> Vec<String> {
    line.split_whitespace().map(String::from).collect()
}

#[test]
fn at_most_64_variables_and_the_later_of_a_name_wins() {
    let many = |n: usize| (0..n).map(|i| format!("-e V{i}=x ")).collect::<String>();
    let (options, at) = Options::parse(&words(&(many(64) + "-e v0=y P.COM"))).unwrap();
    assert_eq!((options.variables.len(), at), (64, 130));
    assert!(options.variables.contains(&("v0".into(), "y".into())));
    assert!(Options::parse(&words(&(many(65) + "P.COM"))).is_err());
}

#[test]
fn listening_needs_the_network_and_options_end_at_the_program() {
    assert!(Options::parse(&words("--listen P.COM")).is_err());
    let (options, at) = Options::parse(&words("-n --listen P.COM -p")).unwrap();
    assert!(options.network && options.listen && !options.dpmi);
    assert_eq!(at, 2);
    for bad in ["-e", "-e novalue P.COM", "-e =x P.COM", "-a"] {
        assert!(Options::parse(&words(bad)).is_err(), "{bad}");
    }
}
