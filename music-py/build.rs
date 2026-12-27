fn main() {
    // An extension module leaves the Python symbols unresolved until the interpreter loads it, which
    // MacOS linkers reject unless told otherwise.
    pyo3_build_config::add_extension_module_link_args();
}
