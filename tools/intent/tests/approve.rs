#[allow(dead_code)]
mod t3;

use std::io;

fn main() {
    let proposal = io::read_to_string(io::stdin()).unwrap();
    let home = tempfile::tempdir().unwrap().keep().join("t3");
    t3::Chat::open(&home).answer(&proposal);
    println!("{}", home.display());
}
