fn main() {
    // sqlx::migrate! embeds these files, but Cargo cannot see that by itself.
    println!("cargo::rerun-if-changed=../../migrations");
}
