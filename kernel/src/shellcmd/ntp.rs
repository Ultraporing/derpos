//! `ntp`: automatic time, the time servers, synchronising now, and what the last synchronisation did.

use crate::clock::{self, format, local, sntp, sync};
use crate::{println, script, settings};
use alloc::string::String;
use alloc::vec::Vec;

fn fail(message: &str) {
    println!("{message}");
    script::fail();
}

/// `2026-12-07 08:40:20 UTC (09:40:20 CET)` for an instant.
fn both(utc: i64) -> String {
    let (c, offset) = local::local(utc);
    let zero = local::Offset { seconds: 0, dst: false, abbreviation: "UTC" };
    let in_utc = format::format("%F %T UTC", &clock::civil::from_unix(utc), &zero, utc);
    alloc::format!("{in_utc} ({})", format::format("%T %Z", &c, &offset, utc))
}

fn show() {
    let s = settings::get();
    let st = sync::status();
    println!("automatic time: {}", if s.auto_time { "on" } else { "off" });
    println!("time servers:");
    for (i, server) in s.time_servers.iter().enumerate() {
        println!("  {}  {server}", i + 1);
    }
    let state = match (st.running, st.next_in_s) {
        (true, _) => String::from("synchronising now"),
        (false, Some(n)) if s.auto_time => alloc::format!("idle, next automatic try in {n} s"),
        _ if !s.auto_time => String::from("idle (automatic time is off)"),
        _ => String::from("idle (no network link)"),
    };
    println!("state: {state}");
    match st.last_success_utc {
        Some(utc) => {
            println!("last successful synchronisation: {}", both(utc));
            println!("time server: {}", st.server);
            let change = if st.stepped { "clock was set" } else { "clock was close enough, left alone" };
            println!("offset: {:+} ms ({change})", st.offset_ms);
        }
        None => println!("last successful synchronisation: never (since boot)"),
    }
    if !st.last_error.is_empty() {
        println!("last error: {} (failures in a row: {})", st.last_error, st.failures_in_a_row);
    }
}

fn sync_command(server: Option<&str>) {
    if let Some(s) = server.filter(|s| sntp::split_server(s).is_none()) {
        return fail(&alloc::format!("ntp: \"{s}\" is not a valid server name or address (name[:port])"));
    }
    match sync::sync_blocking(server) {
        Ok((server, offset, stepped)) => {
            if let Some(utc) = clock::now() {
                println!("{}", format::format("%a %d %b %Y %T %Z", &local::local(utc).0, &local::local(utc).1, utc));
            }
            let action = if stepped { "the clock was set" } else { "the clock was already right" };
            println!("ntp: {server}, offset {offset:+} ms, {action}");
        }
        Err(e) => fail(&alloc::format!("ntp: {e}")),
    }
}

fn servers_command(words: &[&str]) {
    let mut list = settings::get().time_servers;
    let valid = |name: &str| {
        let ok = sntp::split_server(name).is_some();
        if !ok {
            fail(&alloc::format!("ntp: \"{name}\" is not a valid server name or address (name[:port])"));
        }
        ok
    };
    let index = |n: &str, len: usize| match n.parse::<usize>() {
        Ok(i) if (1..=len).contains(&i) => Some(i - 1),
        _ => {
            fail(&alloc::format!("ntp: there is no server number {n} (1..{len})"));
            None
        }
    };
    match words {
        [] | ["list"] => {
            for (i, server) in list.iter().enumerate() {
                println!("{}  {server}", i + 1);
            }
            return;
        }
        ["add", name] if valid(name) => {
            if list.len() >= sntp::MAX_SERVERS {
                return fail(&alloc::format!("ntp: at most {} servers (delete one first)", sntp::MAX_SERVERS));
            }
            list.push(String::from(*name));
        }
        ["del", n] => {
            let by_name = list.iter().position(|s| s == n);
            let Some(i) = by_name.or_else(|| index(n, list.len())) else { return };
            list.remove(i);
        }
        ["set", n, name] if valid(name) => {
            let Some(i) = index(n, list.len()) else { return };
            list[i] = String::from(*name);
        }
        ["reset"] => list = sntp::DEFAULT_SERVERS.iter().map(|s| String::from(*s)).collect(),
        ["add", _] | ["set", _, _] => return, // the message is out
        _ => return fail("usage: ntp server [list | add <name> | del <n|name> | set <n> <name> | reset]"),
    }
    settings::update(|s| s.time_servers = list.clone());
    for (i, server) in settings::get().time_servers.iter().enumerate() {
        println!("{}  {server}", i + 1);
    }
}

/// `ntp`, `ntp sync [server]`, `ntp auto on|off`, `ntp server ...`.
pub fn ntp(args: &str) {
    let words = crate::pipe::words(args);
    let words: Vec<&str> = words.iter().map(String::as_str).collect();
    match words.as_slice() {
        [] | ["status"] => show(),
        ["on"] | ["off"] | ["auto", "on"] | ["auto", "off"] => {
            let on = words[words.len() - 1] == "on";
            settings::update(|s| s.auto_time = on);
            println!("automatic time: {}", if on { "on (the clock is set from the time servers)" } else { "off" });
        }
        ["sync"] => sync_command(None),
        ["sync", server] => sync_command(Some(server)),
        ["server", rest @ ..] => servers_command(rest),
        _ => fail("usage: ntp [status | sync [server] | auto on|off | server list|add|del|set|reset]"),
    }
}
