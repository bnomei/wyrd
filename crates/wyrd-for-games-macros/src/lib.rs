#![forbid(unsafe_code)]

//! Compile named `weave!`, `pattern!` and `view!` modules for `wyrd-for-games`.
//!
//! The macro resolves graph bindings and lowers expressions to `Composer`
//! calls. Rust checks typed wires. The engine checks explicit catalog ports
//! and graph structure at construction, then resource limits at bind.
//! Enable `declarations` on the engine to use these macros.

mod bindings;
mod expression;
mod view;

#[cfg(test)]
mod tests;

use std::collections::BTreeMap;

use proc_macro2::{TokenStream, TokenTree};
use quote::{format_ident, quote};
use syn::ext::IdentExt;
use syn::parse::{ParseStream, Parser};
use syn::{braced, Error, Expr, Ident, LitStr, Path, Result, Token, Visibility};

/// Expand a declaration through the engine's `weave!`, `pattern!` or `view!` wrapper.
///
/// The wrapper supplies its `$crate` path so generated code also works when
/// the caller renames the engine dependency.
#[proc_macro]
pub fn __declare(input: proc_macro::TokenStream) -> proc_macro::TokenStream {
    declaration
        .parse(input)
        .unwrap_or_else(Error::into_compile_error)
        .into()
}

fn word(input: ParseStream, expected: &str) -> Result<()> {
    let name = input.parse::<Ident>()?;
    if name != expected {
        return Err(Error::new(name.span(), format!("expected `{expected}`")));
    }
    Ok(())
}

fn starts(input: ParseStream, name: &str) -> bool {
    input.fork().parse::<Ident>().is_ok_and(|i| i == name)
}

fn section<'a>(input: ParseStream<'a>, name: &str) -> Result<syn::parse::ParseBuffer<'a>> {
    word(input, name)?;
    let contents;
    braced!(contents in input);
    Ok(contents)
}

struct Field {
    name: Ident,
    domain: Ident,
}

fn domain(input: ParseStream) -> Result<Ident> {
    let name = input.parse::<Ident>()?;
    match name.to_string().as_str() {
        "Bool" | "Count" | "Level" => Ok(name),
        _ => Err(Error::new(name.span(), "expected Bool, Count or Level")),
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Binding {
    Wire,
    Choice,
    Pattern,
    Catalog,
}

/// Bindings become visible only after their defining expression. Host fields
/// retain declaration order independently of the symbol table's key order.
#[derive(Default)]
struct Graph {
    symbols: BTreeMap<String, Binding>,
    senses: Vec<Field>,
    outputs: Vec<Field>,
    statements: TokenStream,
    next: usize,
    persistent: bool,
    pattern: bool,
}

fn declaration(input: ParseStream) -> Result<TokenStream> {
    let root: TokenTree = input.parse()?;
    let kind: Ident = input.parse()?;
    let vis: Visibility = input.parse()?;
    input.parse::<Token![mod]>()?;
    let name: Ident = input.parse()?;
    let body;
    braced!(body in input);
    if kind == "view" {
        let items = view::View::parse(&body, None)?.standalone();
        return Ok(quote! {
            /// Typed state reader bound to an existing compiled plan.
            #vis mod #name {
                use #root::__private::api as __wyrd;
                #items
            }
        });
    }
    let pattern = kind == "pattern";
    word(&body, "id")?;
    body.parse::<Token![:]>()?;
    let id: LitStr = body.parse()?;
    body.parse::<Token![;]>()?;
    let persistent = !pattern && starts(&body, "mode");
    if persistent {
        word(&body, "mode")?;
        body.parse::<Token![:]>()?;
        word(&body, "persistent")?;
        body.parse::<Token![;]>()?;
    }
    let mut graph = Graph {
        persistent,
        pattern,
        ..Graph::default()
    };
    graph.read_senses(&section(&body, "senses")?)?;
    if starts(&body, "patterns") {
        graph.read_patterns(&section(&body, "patterns")?)?;
    }
    graph.read_knots(&section(&body, "knots")?)?;
    graph.read_threads(&section(
        &body,
        if pattern { "exports" } else { "threads" },
    )?)?;
    let view = if starts(&body, "view") {
        if !persistent {
            return Err(body.error("a view requires a weave with `mode: persistent;`"));
        }
        Some(view::View::parse(&section(&body, "view")?, Some(&graph))?)
    } else {
        None
    };
    let items = if pattern {
        graph.pattern_items()
    } else {
        graph.weave_items(view)
    };
    Ok(quote! {
        #[doc = ::core::concat!("Graph declaration `", #id, "`.")]
        #vis mod #name {
            #[allow(unused_imports)]
            use super::*;
            use #root::__private::api as __wyrd;
            #[allow(unused_imports)]
            use __wyrd::KnotKind;
            /// Authored identity of the declaration.
            pub const ID: &str = #id;
            #items
        }
    })
}

fn local(name: &Ident) -> Ident {
    format_ident!("__wire_{}", name)
}

fn output_id(name: &Ident) -> String {
    // Names, nested expressions and pattern instances use identifiers, dots
    // and slashes. Keep host endpoints disjoint even for a knot named `out`.
    format!("out:{}", name.unraw())
}

impl Graph {
    fn define(&mut self, name: &Ident, binding: Binding) -> Result<()> {
        if self
            .symbols
            .insert(name.unraw().to_string(), binding)
            .is_some()
        {
            return Err(Error::new(name.span(), "duplicate graph binding"));
        }
        Ok(())
    }

    fn lookup(&self, name: &Ident) -> Result<Binding> {
        self.symbols
            .get(&name.unraw().to_string())
            .copied()
            .ok_or_else(|| Error::new(name.span(), "unknown graph binding; declare it before use"))
    }

    fn id(&self, label: &str) -> TokenStream {
        if self.pattern {
            quote!(&__wyrd::__private::format!("{}/{}", __prefix, #label))
        } else {
            quote!(#label)
        }
    }

    fn read_senses(&mut self, input: ParseStream) -> Result<()> {
        while !input.is_empty() {
            let names =
                syn::punctuated::Punctuated::<Ident, Token![,]>::parse_separated_nonempty(input)?;
            input.parse::<Token![:]>()?;
            let domain = domain(input)?;
            input.parse::<Token![;]>()?;
            for name in names {
                self.define(&name, Binding::Wire)?;
                let wire = local(&name);
                let value = if self.pattern {
                    quote!(__inputs.#name)
                } else {
                    let method = format_ident!("{}_input", domain.to_string().to_lowercase());
                    let label = name.unraw().to_string();
                    quote!(__c.#method(#label)?)
                };
                self.statements.extend(quote!(let #wire = #value;));
                self.senses.push(Field {
                    name,
                    domain: domain.clone(),
                });
            }
        }
        Ok(())
    }

    fn read_patterns(&mut self, input: ParseStream) -> Result<()> {
        while !input.is_empty() {
            let name: Ident = input.parse()?;
            input.parse::<Token![=]>()?;
            let path = input.call(Path::parse_mod_style)?;
            let fields;
            braced!(fields in input);
            let mut args = TokenStream::new();
            while !fields.is_empty() {
                let key: Ident = fields.parse()?;
                let wire = if fields.parse::<Option<Token![:]>>()?.is_some() {
                    self.expr(&fields.parse()?, &format!("{name}.{key}"))?
                } else {
                    self.wire(&key, None)?
                };
                args.extend(quote!(#key: #wire.clone(),));
                if !fields.is_empty() {
                    fields.parse::<Token![,]>()?;
                }
            }
            input.parse::<Token![;]>()?;
            self.define(&name, Binding::Pattern)?;
            let prefix = self.id(&name.to_string());
            let wire = local(&name);
            self.statements.extend(quote! {
                let #wire = #path::compose(__c, #prefix, #path::Inputs { #args })?;
            });
        }
        Ok(())
    }

    fn read_knots(&mut self, input: ParseStream) -> Result<()> {
        while !input.is_empty() {
            let name: Ident = input.parse()?;
            let label = name.unraw().to_string();
            input.parse::<Token![=]>()?;
            let (binding, value) = if starts(input, "last")
                && (input.peek2(syn::token::Brace) || starts_from(input))
            {
                (Binding::Choice, self.choice(input, &label)?)
            } else if starts(input, "KnotKind") && input.peek2(Token![::]) {
                if !self.persistent {
                    return Err(input.error("explicit catalog knots require `mode: persistent;`"));
                }
                let kind: Expr = input.parse()?;
                (Binding::Catalog, quote!(__c.knot(#label, #kind)?))
            } else {
                let expr: Expr = input.parse()?;
                let result = self.expr(&expr, &label)?;
                (Binding::Wire, quote!(#result.clone()))
            };
            input.parse::<Token![;]>()?;
            self.define(&name, binding)?;
            let wire = local(&name);
            self.statements.extend(quote!(let #wire = #value;));
        }
        Ok(())
    }

    fn read_threads(&mut self, input: ParseStream) -> Result<()> {
        while !input.is_empty() {
            let source: Ident = input.parse()?;
            let port = if input.parse::<Option<Token![.]>>()?.is_some() {
                Some(input.parse::<Ident>()?)
            } else {
                None
            };
            let raw = self.lookup(&source)? == Binding::Catalog;
            let output = if raw {
                let handle = local(&source);
                let port = port
                    .ok_or_else(|| Error::new(source.span(), "expected a catalog output port"))?
                    .to_string();
                quote!(__c.output(&#handle, #port)?)
            } else {
                self.wire(&source, port.as_ref())?
            };
            input.parse::<Token![->]>()?;
            let name: Ident = input.parse()?;
            if input.parse::<Option<Token![.]>>()?.is_some() {
                if self.lookup(&name)? != Binding::Catalog {
                    return Err(Error::new(name.span(), "expected an explicit catalog knot"));
                }
                let port = input.call(Ident::parse_any)?.to_string();
                let handle = local(&name);
                let from = if raw {
                    quote!(&#output)
                } else {
                    quote!(#output.port())
                };
                self.statements
                    .extend(quote!(__c.thread(#from, &__c.input(&#handle, #port)?)?;));
            } else {
                input.parse::<Token![:]>()?;
                let domain = domain(input)?;
                if self.outputs.iter().any(|f| f.name == name) {
                    return Err(Error::new(name.span(), "duplicate output name"));
                }
                let path = name.unraw().to_string();
                let id = output_id(&name);
                let export = format_ident!("__out_{}", name);
                let span = source.span().resolved_at(proc_macro2::Span::call_site());
                self.statements.extend(if self.pattern {
                    quote::quote_spanned!(span=> let #export: __wyrd::Wire<__wyrd::#domain> = #output.clone();)
                } else if raw {
                    quote! {
                        let #export = __c.knot(#id, KnotKind::signal_out(#path, __wyrd::SignalDomain::#domain))?;
                        __c.thread(&#output, &__c.input(&#export, "in")?)?;
                    }
                } else {
                    quote::quote_spanned!(span=> __c.signal_out::<__wyrd::#domain>(#id, #path, &#output)?;)
                });
                self.outputs.push(Field { name, domain });
            }
            input.parse::<Token![;]>()?;
        }
        Ok(())
    }
}

fn starts_from(input: ParseStream) -> bool {
    let look = input.fork();
    look.parse::<Ident>().is_ok() && starts(&look, "from")
}
