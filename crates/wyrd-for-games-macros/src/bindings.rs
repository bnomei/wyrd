//! Generate the boundary between typed graph wires and host values.
//!
//! A pattern borrows its caller's composer. A named weave resolves typed
//! input blocks once per runtime. Stateless `eval` reads output slots as soon
//! as the graph settles. Persistent `signals` reads through knot handles so
//! restored ports remain visible even when the outbox is empty.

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
        // Group only neighbors: a rejected level must leave later fields untouched.
        // Senses are the graph's first knots, so a field's position is its knot.
        let mut names = Vec::new();
        let mut blocks = TokenStream::new();
        let mut resolve = TokenStream::new();
        let mut writes = TokenStream::new();
        let mut fields = &self.senses[..];
        while let Some(first) = fields.first() {
            let domain = &first.domain;
            let len = fields.iter().take_while(|f| f.domain == *domain).count();
            let start = self.senses.len() - fields.len();
            let (group, rest) = fields.split_at(len);
            fields = rest;
            let block = format_ident!("__sense_{}", first.name);
            let senses = group.iter().map(|f| f.name.unraw().to_string());
            let inputs = group.iter().map(|f| &f.name);
            blocks.extend(
                quote!(#block: __wyrd::__private::SenseBlock<__wyrd::#domain, #start, #len>,),
            );
            resolve.extend(
                quote!(#block: __wyrd::__private::SenseBlock::resolve(&runtime, [#(#senses),*])?,),
            );
            writes.extend(quote!(#block.write(__writer, [#(senses.#inputs),*])?;));
            names.push(block);
        }
        let reads = self
            .outputs
            .iter()
            .enumerate()
            .map(|(i, Field { name, domain })| {
                let signal = if self.persistent {
                    quote!(self.runtime.signal_input(self.__signals[#i])?)
                } else {
                    quote!(__signals[#i])
                };
                let value = if domain == "Bool" {
                    quote!(__wyrd::is_truthy(#signal))
                } else if domain == "Count" {
                    quote!(#signal as i32)
                } else {
                    signal
                };
                quote!(#name: #value)
            });
        let sense_count = self.senses.len();
        let signal_count = self.outputs.len();
        let signal_names = self.outputs.iter().map(|f| super::output_id(&f.name));
        let (signals_type, resolve_signals) = if self.persistent {
            (
                quote!([__wyrd::runtime::KnotHandle; #signal_count]),
                quote!([#(runtime.required_knot(#signal_names)?),*]),
            )
        } else {
            (
                quote!(__wyrd::__private::Evaluation<#sense_count, #signal_count>),
                quote!(__wyrd::__private::Evaluation::resolve(&runtime, [#(#signal_names),*])?),
            )
        };
        let lifecycle = if self.persistent {
            quote! {
                /// Start a frame, clear the previous outbox and write all senses.
                ///
                /// A rejected write returns a `HandleError` without rolling back
                /// earlier writes. Resample the full frame successfully before `loom`.
                pub fn sample(&mut self, time: __wyrd::HostTime, senses: &Senses)
                    -> ::core::result::Result<(), __wyrd::HandleError>
                {
                    let Self { runtime, #(#names,)* .. } = self;
                    runtime.begin_frame(time);
                    let __writer = &mut runtime.port_writer();
                    #writes
                    Ok(())
                }
                /// Read the last settled outputs without advancing state or draining the outbox.
                /// Sampling alone leaves these values unchanged. Restoring a checkpoint
                /// makes its outputs readable immediately, even with an empty outbox.
                pub fn signals(&self) -> ::core::result::Result<Signals, __wyrd::HandleError> {
                    Ok(Signals { #(#reads,)* })
                }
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
                /// Each call starts a frame, writes senses in declaration order and
                /// settles once. A rejected value (such as a non-finite f32 level)
                /// leaves earlier writes in place and the outbox empty. The graph
                /// does not settle. Retry with a complete, corrected sample.
                pub fn eval(&mut self, time: __wyrd::HostTime, senses: &Senses)
                    -> ::core::result::Result<Signals, __wyrd::HandleError>
                {
                    let Self { runtime, __signals, #(#names,)* } = self;
                    runtime.begin_frame(time);
                    let __signals = __signals.run(runtime, |__writer| {
                        #writes
                        Ok(())
                    })?;
                    Ok(Signals { #(#reads,)* })
                }
            }
        };
        quote! {
            /// A complete sample of host facts.
            #[derive(Clone, Copy, Debug, PartialEq)]
            pub struct Senses { #(#senses,)* }
            /// Typed values of the declared signal paths.
            #[derive(Clone, Copy, Debug, PartialEq)]
            pub struct Signals { #(#signals,)* }
            /// Reuse this binding across samples. Its resolved inputs and outputs
            /// belong to this runtime, even after an in-place restore.
            pub struct Bound {
                runtime: __wyrd::Runtime,
                #blocks
                __signals: #signals_type,
            }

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
                Ok(Bound {
                    #resolve
                    __signals: #resolve_signals,
                    runtime,
                })
            }

            impl Bound {
                /// Inspect the runtime and its ordered outbox.
                pub fn runtime(&self) -> &__wyrd::Runtime { &self.runtime }
                #lifecycle
            }
        }
    }
}
