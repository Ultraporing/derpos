//! Linux drivers as modules (#39). So far: loading a C object and running it.

mod exports;
mod load;

/// `lxmod`: loads the built-in test module and runs it.
pub fn test() {
    let object = include_bytes!(concat!(env!("OUT_DIR"), "/hello.o"));
    match load::Module::load(object) {
        // SAFETY: the object is part of the signed kernel image, and `init_module` takes nothing
        Ok(module) => match unsafe { module.run("init_module") } {
            Ok(result) => crate::println!("module returned {result}"),
            Err(e) => crate::println!("lxmod: {e}"),
        },
        Err(e) => crate::println!("lxmod: {e}"),
    }
}
