fn main() {
    println!("cargo:rustc-link-arg-cdylib=/DELAYLOAD:zip-probe-delayed.dll");
    println!("cargo:rustc-link-lib=delayimp");
}
