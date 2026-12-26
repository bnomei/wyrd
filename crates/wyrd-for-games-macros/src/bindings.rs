//! Generate the boundary between typed graph wires and host values.
//!
//! A pattern borrows its caller's composer. A complete weave resolves dense
//! handles once at bind, then reuses them for every sample and signal read.

use quote::{format_ident, quote};
use syn::ext::IdentExt;

use super::{Field, Graph, TokenStream};

impl Field {
    fn host_field(&self) -> TokenStream {
        let name = &self.name;
        let (ty, doc) = if self.domain == "Bool" {
            (quote!(bool), "Boolean encoded as the graph's zero or one.")
        } else if self.domain == "Count" {
            (
                quote!(i32),
                "Whole count, subject to the active signal path's precision.",
            )
        } else {
            (
                quote!(__wyrd::Signal),
                "Level in the active signal encoding (f32 or Q16).",
            )
        };
        quote!(#[doc = #doc] pub #name: #ty)
    }

    fn wire_field(&self) -> TokenStream {
        let Self { name, domain } = self;
        quote! {
            /// This wire belongs to the enclosing graph's composer.
            pub #name: __wyrd::Wire<__wyrd::#domain>
        }
    }
}

impl Graph {
    pub(super) fn pattern_items(&self) -> TokenStream {
        let inputs = self.senses.iter().map(Field::wire_field);
        let outputs = self.outputs.iter().map(Field::wire_field);
        let exports = self.outputs.iter().map(|f| {
            let name = &f.name;
            let wire = format_ident!("__out_{}", name);
            quote!(#name: #wire)
        });
        let body = &self.statements;
        quote! {
            /// Typed wires supplied by the enclosing graph.
            pub struct Inputs { #(#inputs,)* }
            /// Wires exported from this pattern instance.
            pub struct Outputs { #(#outputs,)* }

            /// Add one instance to the enclosing graph without creating host endpoints.
            ///
            /// Supply wires from the same composer and a distinct prefix for each
            /// instance. Conflicting knot names and invalid connections return a
            /// `BuildError`. The enclosing graph validates the complete wiring.
            pub fn compose(__c: &mut __wyrd::Composer, __prefix: &str, __inputs: Inputs)
                -> ::core::result::Result<Outputs, __wyrd::BuildError>
            {
                #body
                Ok(Outputs { #(#exports,)* })
            }
        }
    }

    pub(super) fn weave_items(&self) -> TokenStream {
        let body = &self.statements;
        let senses = self.senses.iter().map(Field::host_field);
        let signals = self.outputs.iter().map(Field::host_field);
        let mut handles = TokenStream::new();
        let mut resolve = TokenStream::new();
        let mut writes = TokenStream::new();
        let mut reads = TokenStream::new();
        for Field { name, domain } in &self.senses {
            let key = name.unraw().to_string();
            let handle = format_ident!("__sense_{}", name);
            handles.extend(quote!(#handle: __wyrd::SenseId,));
            resolve.extend(quote!(#handle: runtime.required_sense(#key)?,));
            writes.extend(if domain == "Bool" {
                quote!(writer.set_bool(self.#handle, senses.#name)?;)
            } else if domain == "Count" {
                quote!(writer.set_sense(self.#handle, __wyrd::from_count(senses.#name))?;)
            } else {
                quote!(writer.set_sense(self.#handle, senses.#name)?;)
            });
        }
        for Field { name, domain } in &self.outputs {
            let key = super::output_id(name);
            let handle = format_ident!("__signal_{}", name);
            handles.extend(quote!(#handle: __wyrd::runtime::KnotHandle,));
            resolve.extend(quote!(#handle: runtime.required_knot(#key)?,));
            // Read by dense handle, independently of the order in which the
            // outbox was populated.
            let value = quote!(self.runtime.signal_input(self.#handle)?);
            let decoded = if domain == "Bool" {
                quote!(__wyrd::is_truthy(#value))
            } else if domain == "Count" {
                quote!(#value as i32)
            } else {
                value
            };
            reads.extend(quote!(#name: #decoded,));
        }
        let lifecycle = if self.persistent {
            quote! {
                /// Advance state once and append this pass's effects to the outbox.
                /// Each call advances timers and edge history, even at the same host tick.
                pub fn loom(&mut self) { self.runtime.loom(); }
                /// Restore a checkpoint in place with `runtime_mut().restore(&checkpoint)`.
                /// Replacing the runtime invalidates the binding's cached handles.
                pub fn runtime_mut(&mut self) -> &mut __wyrd::Runtime { &mut self.runtime }
            }
        } else {
            quote! {
                /// Evaluate one independent candidate, even at the same tick as the last.
                ///
                /// Each call starts a frame, writes every sense and settles once. If a
                /// write fails (for example, a non-finite f32 level), the graph does
                /// not settle. Retry with a complete, corrected sample.
                pub fn eval(&mut self, time: __wyrd::HostTime, senses: &Senses)
                    -> ::core::result::Result<Signals, __wyrd::HandleError>
                {
                    self.sample(time, senses)?;
                    self.runtime.loom();
                    self.signals()
                }
            }
        };
        let vis = self.persistent.then(|| quote!(pub));
        quote! {
            /// A complete sample of host facts.
            #[derive(Clone, Copy, Debug, PartialEq)]
            pub struct Senses { #(#senses,)* }
            /// Typed values of the declared signal paths.
            #[derive(Clone, Copy, Debug, PartialEq)]
            pub struct Signals { #(#signals,)* }
            /// Reuse this binding across samples. It owns one runtime and the
            /// handles resolved against that runtime.
            pub struct Bound { runtime: __wyrd::Runtime, #handles }

            /// Build the graph for inspection or budget checks without binding a runtime.
            /// Wiring and structural validation failures return a `BuildError`.
            pub fn weave() -> ::core::result::Result<__wyrd::Weave, __wyrd::BuildError> {
                Ok(__wyrd::Weave::compose(ID, |__c| {
                    #body
                    Ok(())
                })?)
            }

            /// Build and bind a fresh runtime using the default limits and seed.
            /// See `bind_with` to choose a different budget for this graph.
            pub fn bind() -> ::core::result::Result<Bound, __wyrd::RecipeError> {
                bind_with(__wyrd::BindOpts::default())
            }

            /// Build, bind and resolve all host endpoints with the supplied limits and seed.
            /// `RecipeError` distinguishes graph construction, binding (including budget
            /// violations) and endpoint resolution failures.
            pub fn bind_with(opts: __wyrd::BindOpts) -> ::core::result::Result<Bound, __wyrd::RecipeError> {
                let runtime = __wyrd::Runtime::bind(weave()?, opts)?;
                Ok(Bound { #resolve runtime })
            }

            impl Bound {
                /// Inspect the runtime and its ordered outbox.
                pub fn runtime(&self) -> &__wyrd::Runtime { &self.runtime }
                /// Start a frame, clear the previous outbox and write all senses.
                ///
                /// A rejected write returns a `HandleError` without rolling back
                /// earlier writes. Resample the full frame successfully before `loom`.
                #vis fn sample(&mut self, time: __wyrd::HostTime, senses: &Senses)
                    -> ::core::result::Result<(), __wyrd::HandleError>
                {
                    self.runtime.begin_frame(time);
                    let mut writer = self.runtime.port_writer();
                    #writes
                    Ok(())
                }
                /// Read the last settled outputs without advancing state or draining the outbox.
                /// Sampling alone leaves these values unchanged. Restoring a checkpoint
                /// makes its outputs readable immediately, even with an empty outbox.
                #vis fn signals(&self) -> ::core::result::Result<Signals, __wyrd::HandleError> {
                    Ok(Signals { #reads })
                }
                #lifecycle
            }
        }
    }
}
