//! Lower standalone and inline state views to the same plan layout and frame reads.
//!
//! The declaration knows field names and domains. Only the compiled plan can
//! check knot kinds, resolve late-bound names and select the members of groups.

use std::collections::BTreeSet;

use proc_macro2::Span;
use quote::quote;
use syn::ext::IdentExt;
use syn::parse::ParseStream;
use syn::{parenthesized, Error, Ident, LitStr, Result, Token};

use super::bindings::{decode, host_struct};
use super::{domain, output_id, Binding, Field, Graph, TokenStream};

#[derive(Default)]
pub(super) struct View {
    names: Vec<Ident>,
    selectors: Vec<TokenStream>,
    fields: TokenStream,
    reads: TokenStream,
    borrows: bool,
    has_signal: bool,
}

enum Value {
    Fixed(TokenStream),
    Domain(Ident),
    Signal,
    Borrowed(TokenStream),
}

enum Named {
    Held,
    Signal,
    Sink,
    Knot(TokenStream, Value),
}

impl Named {
    fn inline_target(&self, graph: &Graph, name: &Ident) -> Result<(String, Option<Ident>)> {
        let id = name.unraw();
        let (fields, label, message) = match self {
            Self::Held => (&graph.senses, id.to_string(), "unknown sense in view"),
            // Use the declared sink even if another knot writes to the same host path.
            Self::Signal => (&graph.outputs, output_id(name), "unknown output in view"),
            Self::Sink | Self::Knot(..) => {
                if graph.lookup(name)? != Binding::Catalog {
                    return Err(Error::new(name.span(), "expected an explicit catalog knot"));
                }
                return Ok((id.to_string(), None));
            }
        };
        let field = fields
            .iter()
            .find(|f| f.name.unraw() == id)
            .ok_or_else(|| Error::new(name.span(), message))?;
        Ok((label, Some(field.domain.clone())))
    }
}

fn alias(input: ParseStream, default: Option<Ident>, span: Span) -> Result<Ident> {
    if input.parse::<Option<Token![->]>>()?.is_some() {
        input.parse()
    } else {
        default.ok_or_else(|| Error::new(span, "this selector requires an alias `-> field`"))
    }
}

fn group(op: &Ident, args: ParseStream) -> Result<(TokenStream, TokenStream, Value)> {
    if args.peek(Token![*]) {
        let star = args.parse::<Token![*]>()?;
        return Ok(match op.to_string().as_str() {
            "previous" => (quote!(Edges), quote!(edges), Value::Borrowed(quote!(Edges))),
            "queue" => (
                quote!(Queues),
                quote!(queues),
                Value::Borrowed(quote!(Queues)),
            ),
            _ => return Err(Error::new(star.span, "unsupported wildcard selector")),
        });
    }
    let inner: Ident = args.parse()?;
    let wildcard;
    parenthesized!(wildcard in args);
    wildcard.parse::<Token![*]>()?;
    Ok(
        match (op.to_string().as_str(), inner.to_string().as_str()) {
            ("any", "held") => (
                quote!(AnyHeld),
                quote!(any_held),
                Value::Fixed(quote!(bool)),
            ),
            ("any", "previous") => (
                quote!(AnyPrevious),
                quote!(any_previous),
                Value::Fixed(quote!(bool)),
            ),
            ("min", "count") => (
                quote!(MinCount),
                quote!(min_count),
                Value::Fixed(quote!(::core::option::Option<i32>)),
            ),
            _ => return Err(Error::new(inner.span(), "unsupported view group")),
        },
    )
}

impl View {
    pub(super) fn parse(input: ParseStream, graph: Option<&Graph>) -> Result<Self> {
        if input.is_empty() {
            return Err(input.error("a view needs at least one field"));
        }
        let mut view = Self::default();
        let mut fields = BTreeSet::new();
        while !input.is_empty() {
            let op: Ident = input.parse()?;
            let (name, value, read) = if op == "tick" {
                if input.peek(syn::token::Paren) {
                    return Err(input.error("`tick` takes no arguments"));
                }
                (op.clone(), Value::Fixed(quote!(u64)), quote!(frame.tick()))
            } else {
                let args;
                parenthesized!(args in input);
                let (name, (selector, method, value)) =
                    if op == "any" || op == "min" || args.peek(Token![*]) {
                        let group = group(&op, &args)?;
                        (alias(input, None, op.span())?, group)
                    } else {
                        view.named(&op, &args, input, graph)?
                    };
                // The tick is frame metadata and never occupies a layout slot.
                let index = view.selectors.len();
                view.selectors
                    .push(quote!(__wyrd::__private::Selector::#selector));
                (name, value, quote!(frame.#method(#index)?))
            };
            if !fields.insert(name.unraw().to_string()) {
                return Err(Error::new(name.span(), "duplicate view field"));
            }
            if input.peek(Token![:]) {
                return Err(input.error("this selector does not accept a domain annotation"));
            }
            input.parse::<Token![;]>()?;
            view.push(name, &op, value, read);
        }
        Ok(view)
    }

    fn named(
        &mut self,
        op: &Ident,
        args: ParseStream,
        input: ParseStream,
        graph: Option<&Graph>,
    ) -> Result<(Ident, (TokenStream, TokenStream, Value))> {
        let selector = match op.to_string().as_str() {
            "held" => Named::Held,
            "signal" => Named::Signal,
            "sink" => Named::Sink,
            "latched" => Named::Knot(quote!(Latched), Value::Fixed(quote!(bool))),
            "count" => Named::Knot(quote!(Count), Value::Fixed(quote!(i32))),
            "remaining" => Named::Knot(quote!(Remaining), Value::Fixed(quote!(u16))),
            "previous" => Named::Knot(quote!(Previous), Value::Signal),
            "last_sample" => Named::Knot(quote!(LastSample), Value::Signal),
            "completed" => Named::Knot(quote!(Completed), Value::Fixed(quote!(bool))),
            "queue" => Named::Knot(quote!(Queue), Value::Borrowed(quote!(DelayQueue))),
            _ => return Err(Error::new(op.span(), "unknown view selector")),
        };
        let span = args.span();
        let (field, target, inferred) = if graph.is_some() || args.peek(Ident) {
            let name: Ident = args.parse()?;
            let (label, inferred) = match graph {
                Some(graph) => selector.inline_target(graph, &name)?,
                None => (name.unraw().to_string(), None),
            };
            (alias(input, Some(name), span)?, quote!(#label), inferred)
        } else if args.peek(Token![_]) {
            args.parse::<Token![_]>()?;
            let field = alias(input, None, span)?;
            self.names.push(field.clone());
            let target = quote!(names.#field);
            (field, target, None)
        } else {
            let literal: LitStr = args.parse()?;
            (alias(input, None, span)?, quote!(#literal), None)
        };
        let (variant, method) = match selector {
            Named::Knot(variant, ty) => {
                return Ok((field, (quote!(#variant(#target)), quote!(#op), ty)));
            }
            Named::Held => (quote!(Held), quote!(held)),
            Named::Signal if graph.is_none() => (quote!(Signal), quote!(signal)),
            Named::Signal | Named::Sink => (quote!(Sink), quote!(signal)),
        };
        let domain = if let Some(domain) = inferred {
            domain
        } else {
            if !input.peek(Token![:]) {
                return Err(Error::new(
                    op.span(),
                    "expected a domain `: Bool`, `: Count` or `: Level`",
                ));
            }
            input.parse::<Token![:]>()?;
            domain(input)?
        };
        let bind = quote!(#variant(#target, __wyrd::SignalDomain::#domain));
        Ok((field, (bind, method, Value::Domain(domain))))
    }

    fn push(&mut self, name: Ident, op: &Ident, value: Value, read: TokenStream) {
        let ty = match value {
            Value::Fixed(ty) => ty,
            Value::Domain(domain) => {
                self.has_signal |= domain == "Level";
                let read = decode(&domain, read);
                self.reads.extend(quote!(#name: #read,));
                let field = Field { name, domain }.host_field();
                self.fields.extend(quote!(#field,));
                return;
            }
            Value::Signal => {
                self.has_signal = true;
                quote!(__wyrd::Signal)
            }
            Value::Borrowed(ty) => {
                self.borrows = true;
                self.has_signal = true;
                quote!(__wyrd::#ty<'a>)
            }
        };
        self.fields.extend(quote! {
            #[doc = ::core::concat!("State selected by `", ::core::stringify!(#op), "`.")]
            pub #name: #ty,
        });
        self.reads.extend(quote!(#name: #read,));
    }

    fn items(&self, method: TokenStream) -> (TokenStream, TokenStream) {
        let fields = &self.fields;
        let reads = &self.reads;
        let lifetime = self.borrows.then(|| quote!(<'a>));
        let item = host_struct(
            quote! {
                /// Selected state from one runtime or checked checkpoint, without a settle.
                pub struct View #lifetime { #fields }
            },
            self.has_signal,
        );
        let read = quote! {
            /// Read a runtime or checked checkpoint belonging to this reader's plan.
            #method<'a>(&'a self, source: impl ::core::convert::Into<__wyrd::StateRef<'a>>)
                -> ::core::result::Result<View #lifetime, __wyrd::ViewError>
            {
                let frame = self.__view.read(source)?;
                Ok(View { #reads })
            }
        };
        (item, read)
    }

    pub(super) fn standalone(self) -> TokenStream {
        let (item, read) = self.items(quote!(pub fn read));
        let names = &self.names;
        let selectors = &self.selectors;
        let len = selectors.len();
        let (params, arg) = if names.is_empty() {
            (TokenStream::new(), TokenStream::new())
        } else {
            (
                quote! {
                    /// Exact names supplied at bind time for the `_` selectors.
                    pub struct Names<'a> {
                        #(
                            /// Name to resolve for this view field, not retained by the reader.
                            pub #names: &'a str,
                        )*
                    }
                },
                quote!(, names: Names<'_>),
            )
        };
        quote! {
            #params
            #item
            /// Resolved selectors reusable across instances of one compiled plan.
            pub struct Reader { __view: __wyrd::__private::ViewLayout<#len> }
            /// Resolve names, knot kinds and domains once, before reading state.
            pub fn bind(plan: &__wyrd::CompiledWeave #arg)
                -> ::core::result::Result<Reader, __wyrd::RecipeResolveError>
            {
                Ok(Reader { __view: __wyrd::__private::ViewLayout::bind(plan, [#(#selectors),*])? })
            }
            impl Reader { #read }
        }
    }

    pub(super) fn inline(self) -> (TokenStream, TokenStream, TokenStream) {
        let (item, read) = self.items(quote!(fn __read));
        let selectors = &self.selectors;
        let len = selectors.len();
        let generics = self.borrows.then(|| quote!(<'a>));
        let lifetime = self.borrows.then(|| quote!('a));
        let items = quote! {
            #item
            impl Bound {
                #read
                /// Inspect the current runtime without sampling or advancing it.
                pub fn view #generics(&#lifetime self)
                    -> ::core::result::Result<View #generics, __wyrd::ViewError>
                {
                    self.__read(&self.runtime)
                }
                /// Validate and inspect a checkpoint without restoring it into this runtime.
                pub fn view_at #generics(&#lifetime self, save: &#lifetime __wyrd::RuntimeState)
                    -> ::core::result::Result<View #generics, __wyrd::ViewError>
                {
                    self.__read(self.__view.checked_state(save)?)
                }
            }
        };
        let field = quote!(__view: __wyrd::__private::ViewLayout<#len>,);
        let resolve = quote!(__view: __wyrd::__private::ViewLayout::bind(&runtime.compiled(), [#(#selectors),*])?,);
        (items, field, resolve)
    }
}
