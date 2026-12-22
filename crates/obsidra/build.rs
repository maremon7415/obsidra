fn main() {
    glib_build_tools::compile_resources(&["style", "icons", "../../data"], "resources.gresource.xml", "obsidra.gresource");
}
