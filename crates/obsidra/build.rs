fn main() {
    glib_build_tools::compile_resources(&["style", "../../data"], "resources.gresource.xml", "obsidra.gresource");
}
