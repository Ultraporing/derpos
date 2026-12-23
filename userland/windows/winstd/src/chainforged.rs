//! `hello-winstd chainforged N`: a callback that rewrites the index in the list of calls below its return address,
//! which DerpOS keeps on the program's stack. The program must end and nothing else.

#[link(name = "user32")]
unsafe extern "system" {
    fn EnumDisplayMonitors(dc: usize, clip: *const u8, callback: unsafe extern "system" fn(), data: u64) -> i32;
}

// the callback: the fourth argument goes where DerpOS has the index of the running call
core::arch::global_asm!(".globl forge_chain", "forge_chain:", "mov [rsp + 0x48], r9", "xor eax, eax", "ret");

unsafe extern "system" {
    fn forge_chain();
}

pub fn run(case: &str) {
    // one less than none, and far behind the end
    let index = if case == "0" { u64::MAX } else { 1 << 62 };
    println!("chainforged: {case}");
    // SAFETY: the callback keeps all registers that it has to keep
    unsafe { EnumDisplayMonitors(0, std::ptr::null(), forge_chain, index) };
    println!("chainforged: still here");
}
