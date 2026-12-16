// Rebuild when a migration is added or edited; `migrate!` cannot track the folder on stable.
fn main() {
    println!("cargo:rerun-if-changed=migrations");
}
