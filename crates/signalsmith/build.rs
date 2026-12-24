fn main() {
    println!("cargo::rerun-if-changed=src/wrapper.cpp");
    println!("cargo::rerun-if-changed=vendor");
    cc::Build::new()
        .file("src/wrapper.cpp")
        .include("vendor")
        .cpp(true)
        .std("c++14")
        // Slow without it, also in tests.
        .opt_level(3)
        .warnings(false)
        .compile("signalsmith");
}
