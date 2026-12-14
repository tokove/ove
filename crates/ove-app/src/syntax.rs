use gpui_kit::component::highlighter::{GrammarConfig, LanguageRegistry};

/// Complete the bundled grammars once, before the first editor is created.
pub fn init() {
    use tree_sitter_c_sharp as cs;
    use tree_sitter_powershell as ps;
    use tree_sitter_swift as swift;
    use tree_sitter_xml as xml;

    let registry = LanguageRegistry::singleton();

    // GPUI omits these languages or ships their parsers without highlight queries.
    for (name, language, query) in [
        ("csharp", cs::LANGUAGE, cs::HIGHLIGHTS_QUERY),
        ("swift", swift::LANGUAGE, swift::HIGHLIGHTS_QUERY),
        ("powershell", ps::LANGUAGE, ps::HIGHLIGHTS_QUERY),
        ("xml", xml::LANGUAGE_XML, xml::XML_HIGHLIGHT_QUERY),
    ] {
        let config = GrammarConfig::new(name, language.into(), vec![], query, "", "");
        registry.register(name, &config);
    }

    // C++ and TSX need their base queries. Put specific captures before fallbacks.
    let grammar = |name| {
        registry
            .language(name)
            .expect("enabled tree-sitter grammar")
    };
    let jsx = tree_sitter_javascript::JSX_HIGHLIGHT_QUERY;
    let languages = [
        "rust",
        "cpp",
        "javascript",
        "typescript",
        "tsx",
        "ruby",
        "lua",
        "bash",
    ];
    for name in languages {
        let mut config = grammar(name);
        // GPUI otherwise emits unstyled local captures that mask variable colors.
        config.locals = Default::default();
        let rules = &config.highlights;
        config.highlights = match name {
            "rust" => format!("{rules}\n(identifier) @variable").into(),
            "cpp" => format!("{rules}\n{}", grammar("c").highlights).into(),
            "javascript" => format!("{jsx}\n{rules}").into(),
            "tsx" => format!("{jsx}\n{}", grammar("typescript").highlights).into(),
            "bash" => format!("(variable_name) @variable\n{rules}").into(),
            _ => rules.clone(),
        };
        registry.register(name, &config);
    }
}

#[cfg(test)]
mod tests {
    use gpui_kit::component::highlighter::SyntaxHighlighter;
    use ove_core::language_from_path;

    #[test]
    fn pine_ink_highlights_code_by_file_type() {
        super::init();
        let theme = crate::theme::build_ove_highlight_theme();
        for (file, source, token, role) in [
            ("a.c", "int run() {}", "run", "function"),
            ("a.c", "int count = 1;", "count", "variable"),
            ("a.cpp", "int count = 1;", "count", "variable"),
            ("A.cs", "class A { void run() {} }", "run", "function"),
            ("A.cs", "class A { int count = 1; }", "count", "variable"),
            ("a.css", "a { color: red; }", "color", "property"),
            ("a.diff", "@@ -1 +1 @@\n-old\n+new\n", "new", "string"),
            ("a.go", "package main\nvar count = 1", "count", "variable"),
            ("a.html", "<div>hi</div>", "div", "tag"),
            ("A.java", "class A { void run() {} }", "run", "function"),
            ("A.java", "class A { int count = 1; }", "count", "variable"),
            ("a.js", "function run() {}", "run", "function"),
            ("a.js", "const count = 1;", "count", "variable"),
            ("a.json", r#"{"count": 42}"#, "42", "number"),
            ("a.jsx", "const x = <div />;", "div", "tag"),
            ("a.kt", "val count = 1", "count", "variable"),
            ("a.lua", "local count = 1", "count", "variable"),
            (
                "a.md",
                "```rust\nlet count = 1;\n```\n",
                "count",
                "variable",
            ),
            ("a.md", "# Heading\n", "Heading", "title"),
            ("a.php", "<?php $count = 1;", "count", "variable"),
            ("a.ps1", "$count = 1", "count", "variable"),
            ("a.py", "def run(): pass", "run", "function"),
            ("a.py", "count = 1", "count", "variable"),
            ("a.rb", "def run; end", "run", "function"),
            ("a.rb", "count = 1", "count", "variable"),
            ("a.rs", "fn run() { let count = 1; }", "count", "variable"),
            ("a.rs", "fn run() { run(); }", "run", "function"),
            ("a.rs", "fn f() { let x = LIMIT; }", "LIMIT", "constant"),
            ("a.rs", "fn run(x: u32) -> u32 { x }", "x", "variable"),
            ("a.rs", "fn run() { let s = \"你好\"; }", "你好", "string"),
            ("a.rs", "fn run() { let a = x.value; }", "value", "property"),
            ("a.rs", "// 注释", "注释", "comment"),
            ("a.rs", "fn main() {}", "fn", "keyword"),
            ("a.rs", "struct Point;", "Point", "type"),
            ("a.rs", "fn run() { a.foo(); }", "foo", "function"),
            ("a.sh", "count=1", "count", "variable"),
            ("a.sql", "SELECT 1;", "SELECT", "keyword"),
            ("a.svg", "<svg/>", "svg", "tag"),
            ("a.swift", "func run() {}", "run", "function"),
            ("a.swift", "let count = 1", "count", "variable"),
            ("a.toml", "count = 42", "42", "number"),
            (
                "a.ts",
                "function run(count: number) {}",
                "count",
                "variable",
            ),
            ("a.ts", "const count = 1;", "count", "variable"),
            ("a.ts", "function run() {}", "run", "function"),
            ("a.tsx", "const count = <p/>;", "count", "variable"),
            ("a.tsx", "const x = <div />;", "div", "tag"),
            ("a.yml", "count: 42", "42", "number"),
            ("a.zig", "fn run() void {}", "run", "function"),
            ("a.zig", "const count = 1;", "count", "variable"),
        ] {
            let mut highlighter = SyntaxHighlighter::new(language_from_path(file));
            highlighter.update(None, &source.into(), None);
            let pos = source.rfind(token).unwrap();
            let expected = theme.style.syntax.style(role).unwrap().color.unwrap();
            let spans = highlighter.styles(&(0..source.len()), &theme);
            let actual = spans
                .iter()
                .find(|(range, _)| range.contains(&pos))
                .and_then(|(_, style)| style.color);
            assert_eq!(
                actual,
                Some(expected),
                "{file}: expected {role} for {token}"
            );
        }
    }
}
