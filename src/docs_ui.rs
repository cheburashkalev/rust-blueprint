use eframe::egui::{self, RichText};

use crate::rust_nodes::{
    Documentation, RustFunction, RustModule, standard::StandardLibrary, type_path,
};

pub fn function(ui: &mut egui::Ui, function: &RustFunction, library: Option<&StandardLibrary>) {
    ui.label(RichText::new(&function.path).strong().monospace());
    let docs = if function.docs.signature.is_empty() {
        library
            .and_then(|library| library.function_docs(&function.path))
            .unwrap_or(&function.docs)
    } else {
        &function.docs
    };
    show(ui, docs);
}

pub fn module_for<'a>(path: &str, modules: &'a [RustModule]) -> Option<&'a RustModule> {
    let (module, _) = path.split_once("::")?;
    let index = module
        .strip_prefix("blueprint_module_")?
        .parse::<usize>()
        .ok()?;
    modules.get(index)
}

pub fn type_help(
    ui: &mut egui::Ui,
    ty: &str,
    library: Option<&StandardLibrary>,
    module: Option<&RustModule>,
) {
    ui.label(RichText::new(ty).monospace());
    if let Some(path) = type_path(ty) {
        let docs = module
            .and_then(|module| module.types.get(&path))
            .or_else(|| library.and_then(|library| library.type_docs(&path)));
        if let Some(docs) = docs {
            show(ui, docs);
        }
    }
}

fn show(ui: &mut egui::Ui, docs: &Documentation) {
    if !docs.signature.is_empty() {
        ui.label(RichText::new(&docs.signature).monospace());
    }
    if !docs.summary.is_empty() {
        ui.label(&docs.summary);
    }
    if let Some(url) = &docs.url {
        ui.hyperlink_to("Rust documentation", url);
    }
}
