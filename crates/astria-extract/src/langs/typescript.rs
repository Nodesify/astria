use super::config::LanguageConfig;

pub fn config() -> &'static LanguageConfig {
    static CONFIG: LanguageConfig = LanguageConfig {
        name: astria_core::languages::LanguageId::Typescript
            .registration()
            .name,
        extensions: astria_core::languages::LanguageId::Typescript
            .registration()
            .extensions,
        #[cfg(feature = "lang-typescript")]
        language_fn: || tree_sitter_typescript::LANGUAGE_TYPESCRIPT.into(),
        #[cfg(not(feature = "lang-typescript"))]
        language_fn: || crate::langs::config::missing_language("typescript"),
        compiled_in: cfg!(feature = "lang-typescript"),
        // Interfaces are structural declarations with members: extracting
        // them as class-kind nodes lets dispatch edges link interface
        // members to implementing classes (relation `dispatch`). Abstract
        // classes are their own grammar kind — without it, the most common
        // `extends` target was invisible to the graph.
        class_types: &[
            "class_declaration",
            "abstract_class_declaration",
            "interface_declaration",
        ],
        function_types: &[
            "function_declaration",
            "generator_function_declaration",
            "method_definition",
            "method_signature",
            "function_expression",
            "generator_function",
            "arrow_function",
        ],
        // `export … from './x'` is how a barrel depends on what it
        // re-exports; without the kind here it produced no edge at all.
        import_types: &["import_statement", "import_declaration", "export_statement"],
        call_type: "call_expression",
        name_child: None,
        name_field: "name",
        body_field: Some("body"),
        body_fallback_types: &["statement_block"],
        class_call_names: &[],
        function_call_names: &[],
        import_call_names: &[],
        closure_types: &[],
    };
    &CONFIG
}
