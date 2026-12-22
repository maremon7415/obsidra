fn main() {
    glib_build_tools::compile_resources(&["style", "icons"], "resources.gresource.xml", "obsidra.gresource");
}
