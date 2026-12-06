fn main() {
    let v: Vec<u64> = (1..=10).collect();
    let s: u64 = v.iter().sum();
    println!("Hello from Rust std on DerpOS, sum {s}, args {:?}", std::env::args().collect::<Vec<_>>());
}
