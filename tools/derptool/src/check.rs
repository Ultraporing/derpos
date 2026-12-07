//! Ports of ntfs_check, sign_efi, sbtest.
mod ntfs;
mod rsa;
mod sbtest;
mod sha256;
mod sign;
mod varstore;

pub fn run(tool: &str, args: &[String]) -> i32 {
    match tool {
        "ntfs-check" => ntfs::run(args),
        "sign-efi" => sign::run(args),
        "sbtest" => sbtest::run(args),
        "varstore" => varstore::run(args),
        _ => {
            eprintln!("{tool}: unknown check tool");
            2
        }
    }
}
