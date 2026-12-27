use std::ops::Range;

use anyhow::{Context, Result, ensure};
use quote::ToTokens;
use syn::{spanned::Spanned, visit::Visit};

use super::reverse::{Function, Functions};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TestArgument {
    pub name: String,
    pub rust_type: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TestTemplate {
    pub function_name: String,
    pub suggested_test_name: String,
    pub arguments: Vec<TestArgument>,
    pub expected_type: Option<String>,
}

pub fn template(source: &str, function_index: usize) -> Result<TestTemplate> {
    let functions = Functions::parse(source)?;
    let function = functions
        .items
        .get(function_index)
        .context("Selected function no longer exists")?;
    ensure!(function.has_body(), "Select a function with a body");
    ensure!(
        !function.is_trait_declaration(),
        "Trait declarations without an implementation cannot be tested directly"
    );
    ensure!(
        function.owner.is_none() || function.scoped_generics.is_empty(),
        "Generic methods need explicit receiver and type arguments; add a concrete wrapper and test that wrapper"
    );
    let function_source = source
        .get(function.item_range.clone())
        .context("Selected function has an invalid source range")?;
    let is_async = syn::parse_str::<syn::ItemFn>(function_source)
        .map(|item| item.sig.asyncness.is_some())
        .or_else(|_| {
            syn::parse_str::<syn::ImplItemFn>(function_source)
                .map(|item| item.sig.asyncness.is_some())
        })
        .context("Could not read the selected function signature")?;
    ensure!(
        !is_async,
        "Async functions need an async test runtime; add a test manually or test a synchronous wrapper"
    );

    let settings = function.settings(source)?;
    let arguments = settings
        .inputs
        .iter()
        .enumerate()
        .map(|(index, input)| {
            let argument = syn::parse_str::<syn::FnArg>(input)
                .with_context(|| format!("Could not read function parameter `{input}`"))?;
            Ok(match argument {
                syn::FnArg::Receiver(receiver) => TestArgument {
                    name: "self".into(),
                    rust_type: receiver.to_token_stream().to_string(),
                },
                syn::FnArg::Typed(argument) => TestArgument {
                    name: match argument.pat.as_ref() {
                        syn::Pat::Ident(pattern) => pattern.ident.to_string(),
                        _ => format!("arg{}", index + 1),
                    },
                    rust_type: argument.ty.to_token_stream().to_string(),
                },
            })
        })
        .collect::<Result<Vec<_>>>()?;
    let expected_type = settings.return_type()?.map(str::to_owned);
    ensure!(
        expected_type.as_deref() != Some("!"),
        "Diverging functions do not have a result to compare"
    );
    let leaf = function.name.rsplit("::").next().unwrap_or(&function.name);
    Ok(TestTemplate {
        function_name: function.name.clone(),
        suggested_test_name: format!("test_{leaf}"),
        arguments,
        expected_type: expected_type.filter(|ty| ty != "()"),
    })
}

pub fn insert_test(
    source: &str,
    function_index: usize,
    test_name: &str,
    arguments: &[String],
    expected: Option<&str>,
) -> Result<String> {
    let template = template(source, function_index)?;
    ensure!(
        syn::parse_str::<syn::Ident>(test_name).is_ok(),
        "Enter a valid Rust test function name"
    );
    ensure!(
        arguments.len() == template.arguments.len(),
        "The number of argument expressions changed"
    );
    for (argument, expression) in template.arguments.iter().zip(arguments) {
        syn::parse_str::<syn::Expr>(expression)
            .with_context(|| format!("`{}` is not a valid Rust expression", argument.name))?;
    }
    match (&template.expected_type, expected) {
        (Some(ty), Some(expression)) => {
            syn::parse_str::<syn::Expr>(expression)
                .with_context(|| format!("Expected result is not a Rust expression for `{ty}`"))?;
        }
        (Some(_), None) => anyhow::bail!("Enter the expected result"),
        (None, Some(_)) => anyhow::bail!("This function does not return a value"),
        (None, None) => {}
    }

    let functions = Functions::parse(source)?;
    let function = functions
        .items
        .get(function_index)
        .context("Selected function no longer exists")?;
    ensure!(
        function.name == template.function_name,
        "Selected function changed while the test form was open"
    );
    let file = syn::parse_file(source)?;
    let offset = usize::from(source.starts_with('\u{feff}')) * '\u{feff}'.len_utf8()
        + file.shebang.as_ref().map_or(0, String::len);
    let insertion = if function.owner.is_some() {
        enclosing_impl_end(&file.items, &function.item_range, offset)
            .context("Could not locate the selected method's impl block")?
    } else {
        function.item_range.end
    };
    let source_prefix = source
        .get(..insertion)
        .context("Invalid Rust function source range")?;
    let source_suffix = source
        .get(insertion..)
        .context("Invalid Rust function source range")?;
    let newline = if source.contains("\r\n") {
        "\r\n"
    } else {
        "\n"
    };
    let line_start = source_prefix.rfind('\n').map_or(0, |index| index + 1);
    let indentation: String = source[line_start..]
        .chars()
        .take_while(|character| matches!(character, ' ' | '\t'))
        .collect();
    let mut module_names = ModuleNames::default();
    module_names.visit_file(&file);
    let leaf = function.name.rsplit("::").next().unwrap_or(&function.name);
    let base = format!("rust_blueprint_tests_{leaf}");
    let mut module_name = base.clone();
    let mut suffix = 2;
    while module_names.0.contains(&module_name) {
        module_name = format!("{base}_{suffix}");
        suffix += 1;
    }

    let expressions = arguments.join(", ");
    let call = test_call(function, leaf, &expressions)?;
    let body = if template.expected_type.is_some() {
        format!(
            "        let actual = {call};{newline}        let expected = {};{newline}        assert_eq!(actual, expected);{newline}",
            expected.context("Enter the expected result")?
        )
    } else {
        format!("        {call};{newline}")
    };
    let generated = format!(
        "#[cfg(test)]{newline}mod {module_name} {{{newline}    use super::*;{newline}{newline}    #[test]{newline}    fn {test_name}() {{{newline}        // Rust Blueprint test target: {function_name}{newline}{body}    }}{newline}}}{newline}",
        function_name = template.function_name,
    );
    let generated = generated
        .lines()
        .map(|line| format!("{indentation}{line}", indentation = indentation))
        .collect::<Vec<_>>()
        .join(newline);
    let prefix = format!("{newline}{newline}");
    let mut updated = String::with_capacity(source.len() + generated.len() + newline.len() * 2);
    updated.push_str(source_prefix);
    updated.push_str(&prefix);
    updated.push_str(&generated);
    updated.push_str(source_suffix);
    Ok(updated)
}

fn test_call(function: &Function, leaf: &str, arguments: &str) -> Result<String> {
    if let Some(owner) = &function.owner {
        let owner = owner.rsplit("::").next().unwrap_or(owner);
        if let Some(trait_path) = &function.implementation_trait {
            let trait_name = trait_path.rsplit("::").next().unwrap_or(trait_path);
            Ok(format!("<{owner} as {trait_name}>::{leaf}({arguments})"))
        } else {
            Ok(format!("{owner}::{leaf}({arguments})"))
        }
    } else {
        Ok(format!("{leaf}({arguments})"))
    }
}

fn enclosing_impl_end(
    items: &[syn::Item],
    function_range: &Range<usize>,
    offset: usize,
) -> Option<usize> {
    for item in items {
        match item {
            syn::Item::Impl(item) => {
                let contains = item.items.iter().any(|item| {
                    let syn::ImplItem::Fn(function) = item else {
                        return false;
                    };
                    let range = function.span().byte_range();
                    (range.start + offset..range.end + offset) == *function_range
                });
                if contains {
                    return Some(item.span().byte_range().end + offset);
                }
            }
            syn::Item::Mod(item) => {
                if let Some((_, nested)) = &item.content
                    && let Some(end) = enclosing_impl_end(nested, function_range, offset)
                {
                    return Some(end);
                }
            }
            _ => {}
        }
    }
    None
}

#[derive(Default)]
struct ModuleNames(std::collections::BTreeSet<String>);

impl<'ast> Visit<'ast> for ModuleNames {
    fn visit_item_mod(&mut self, item: &'ast syn::ItemMod) {
        self.0.insert(item.ident.to_string());
        syn::visit::visit_item_mod(self, item);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generates_typed_placeholders_and_equality_for_a_free_function() -> Result<()> {
        let source = "fn add(left: i32, right: i32) -> i32 { left + right }\n";
        let template = template(source, 0)?;
        assert_eq!(template.arguments[0].name, "left");
        assert_eq!(template.arguments[0].rust_type, "i32");
        let generated = insert_test(source, 0, "test_add", &["2".into(), "3".into()], Some("5"))?;
        assert!(generated.contains("let actual = add(2, 3);"));
        assert!(generated.contains("assert_eq!(actual, expected);"));
        assert!(generated.contains("let expected = 5;"));
        assert!(generated.contains("Rust Blueprint test target: add"));
        assert!(Functions::parse(&generated)?.items.len() == 1);
        Ok(())
    }

    #[test]
    fn inserts_method_tests_after_the_impl_and_calls_with_ufcs() -> Result<()> {
        let source =
            "struct Counter(i32);\nimpl Counter {\n    fn value(&self) -> i32 { self.0 }\n}\n";
        let functions = Functions::parse(source)?;
        let method = functions
            .items
            .iter()
            .position(|function| function.name.ends_with("::value"))
            .context("method")?;
        let generated = insert_test(
            source,
            method,
            "test_value",
            &["&Counter(7)".into()],
            Some("7"),
        )?;
        assert!(generated.contains("Counter::value(&Counter(7))"));
        assert!(generated.find("}\n\n#[cfg(test)]").is_some(), "{generated}");
        assert_eq!(Functions::parse(&generated)?.items.len(), 1);

        let directory = tempfile::tempdir()?;
        std::fs::write(directory.path().join("lib.rs"), &generated)?;
        crate::project::test_source_manifest(directory.path(), "lib.rs")?;
        let output = std::process::Command::new("cargo")
            .args(["test", "--offline", "--manifest-path"])
            .arg(directory.path().join("Cargo.toml"))
            .current_dir(directory.path())
            .output()?;
        assert!(
            output.status.success(),
            "{}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        Ok(())
    }

    #[test]
    fn generates_unit_test_without_an_expected_value_and_supports_inferred_generics() -> Result<()>
    {
        let source = "fn reset() {}\n";
        let generated = insert_test(source, 0, "test_reset", &[], None)?;
        assert!(generated.contains("reset();"));
        assert!(!generated.contains("assert_eq!"));
        let generic = "fn identity<T>(value: T) -> T { value }\n";
        let generated = insert_test(
            generic,
            0,
            "test_identity",
            &["String::from(\"blueprint\")".into()],
            Some("String::from(\"blueprint\")"),
        )?;
        assert!(generated.contains("identity(String::from(\"blueprint\"))"));
        assert!(template("async fn pending() -> i32 { 1 }\n", 0).is_err());
        Ok(())
    }
}
