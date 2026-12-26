//! Lower named graph expressions to typed `Composer` calls.
//!
//! Both arms of `if` and every row of `last` become graph inputs. At settle
//! time the runtime selects among their values without calling host code.

use std::collections::BTreeSet;

use quote::{format_ident, quote, quote_spanned};
use syn::parse::ParseStream;
use syn::spanned::Spanned;
use syn::{braced, BinOp, Block, Error, Expr, Ident, Lit, Member, Path, Result, Stmt, Token, UnOp};

use super::{local, starts, word, Binding, Graph, TokenStream};

fn reference(expr: &Expr) -> Result<&Ident> {
    if let Expr::Path(path) = expr {
        if let Some(name) = path.path.get_ident() {
            return Ok(name);
        }
    }
    Err(Error::new_spanned(expr, "expected a graph binding"))
}

fn branch(block: &Block) -> Result<&Expr> {
    if let [Stmt::Expr(expr, None)] = &block.stmts[..] {
        Ok(expr)
    } else {
        Err(Error::new_spanned(
            block,
            "each arm must contain one graph expression",
        ))
    }
}

// Flatten only associative Boolean operations. Reordering arithmetic would
// change saturation and rounding at intermediate knots.
fn terms<'a>(expr: &'a Expr, and: bool, args: &mut Vec<&'a Expr>) {
    if let Expr::Binary(e) = expr {
        if matches!((&e.op, and), (BinOp::And(_), true) | (BinOp::Or(_), false)) {
            terms(&e.left, and, args);
            terms(&e.right, and, args);
            return;
        }
    }
    args.push(expr);
}

impl Graph {
    pub(super) fn wire(&self, name: &Ident, port: Option<&Ident>) -> Result<TokenStream> {
        let wire = local(name);
        match (self.lookup(name)?, port) {
            (Binding::Wire, None) => Ok(quote!(#wire)),
            (Binding::Wire, Some(p)) if p == "out" => Ok(quote!(#wire)),
            (Binding::Pattern, Some(p)) => Ok(quote!(#wire.#p)),
            (Binding::Choice, Some(p)) if p == "out" || p == "matched" => Ok(quote!(#wire.#p)),
            (Binding::Catalog, _) => Err(Error::new(
                name.span(),
                "connect catalog ports in `threads`",
            )),
            (_, Some(p)) => Err(Error::new(p.span(), "unknown output port")),
            (_, None) => Err(Error::new(name.span(), "select a named output port")),
        }
    }

    fn args(&mut self, args: &[&Expr], label: &str) -> Result<Vec<TokenStream>> {
        args.iter()
            .enumerate()
            .map(|(i, e)| self.expr(e, &format!("{label}.{i}")))
            .collect()
    }

    pub(super) fn expr(&mut self, expr: &Expr, label: &str) -> Result<TokenStream> {
        let id = self.id(label);
        // Rust reports domain mismatches at the generated borrow. Point it
        // back to the expression, even inside a large declaration.
        let span = expr.span().resolved_at(proc_macro2::Span::call_site());
        let operation = match expr {
            Expr::Paren(e) => return self.expr(&e.expr, label),
            Expr::Path(_) => return self.wire(reference(expr)?, None),
            Expr::Field(e) => {
                let Member::Named(port) = &e.member else {
                    return Err(Error::new_spanned(&e.member, "expected a named port"));
                };
                return self.wire(reference(&e.base)?, Some(port));
            }
            Expr::Lit(e) => match &e.lit {
                Lit::Bool(b) => quote!(bool_constant(#id, #b)),
                Lit::Int(n) => quote!(count_constant(#id, #n)),
                Lit::Float(n) => quote!(level_constant(#id, #n)),
                _ => {
                    return Err(Error::new_spanned(
                        e,
                        "expected a boolean or numeric literal",
                    ))
                }
            },
            // Keep the sign on integer literals: i32::MIN has no positive i32 counterpart.
            Expr::Unary(e)
                if matches!(e.op, UnOp::Neg(_))
                    && matches!(&*e.expr, Expr::Lit(n) if matches!(n.lit, Lit::Int(_))) =>
            {
                quote!(count_constant(#id, #e))
            }
            Expr::Unary(e) => {
                let arg = self.expr(&e.expr, &format!("{label}.arg"))?;
                match e.op {
                    UnOp::Not(_) => quote_spanned!(span=> not(#id, &#arg)),
                    UnOp::Neg(_) => quote_spanned!(span=> neg(#id, &#arg)),
                    _ => return Err(Error::new_spanned(e.op, "expected `!` or `-`")),
                }
            }
            Expr::Call(call) => {
                let op = reference(&call.func)?;
                if op != "all" && op != "any" {
                    return Err(Error::new(op.span(), "expected `all` or `any`"));
                }
                let args = self.args(&call.args.iter().collect::<Vec<_>>(), label)?;
                quote_spanned!(span=> #op(#id, &[#(&#args),*]))
            }
            Expr::Binary(e) if matches!(e.op, BinOp::And(_) | BinOp::Or(_)) => {
                let and = matches!(e.op, BinOp::And(_));
                let mut operands = Vec::new();
                terms(expr, and, &mut operands);
                let args = self.args(&operands, label)?;
                let op = if and { quote!(all) } else { quote!(any) };
                quote_spanned!(span=> #op(#id, &[#(&#args),*]))
            }
            Expr::Binary(e) => {
                let lhs = self.expr(&e.left, &format!("{label}.lhs"))?;
                let op = match e.op {
                    BinOp::Add(_) => quote!(__wyrd::CalcOp::Add),
                    BinOp::Sub(_) => quote!(__wyrd::CalcOp::Sub),
                    BinOp::Mul(_) => quote!(__wyrd::CalcOp::Mul),
                    BinOp::Div(_) => quote!(__wyrd::CalcOp::Div),
                    BinOp::Eq(_) => quote!(__wyrd::CompareOp::Eq),
                    BinOp::Ne(_) => quote!(__wyrd::CompareOp::Ne),
                    BinOp::Lt(_) => quote!(__wyrd::CompareOp::Lt),
                    BinOp::Le(_) => quote!(__wyrd::CompareOp::Lte),
                    BinOp::Gt(_) => quote!(__wyrd::CompareOp::Gt),
                    BinOp::Ge(_) => quote!(__wyrd::CompareOp::Gte),
                    _ => return Err(Error::new_spanned(e.op, "unsupported graph operator")),
                };
                if matches!(
                    e.op,
                    BinOp::Add(_) | BinOp::Sub(_) | BinOp::Mul(_) | BinOp::Div(_)
                ) {
                    let rhs = self.expr(&e.right, &format!("{label}.rhs"))?;
                    quote_spanned!(span=> calc(#id, #op, &#lhs, &#rhs))
                } else {
                    // A literal threshold fits in the Compare knot itself. Fix its
                    // domain explicitly so a wrong literal still fails at compile time.
                    match &*e.right {
                        Expr::Lit(syn::ExprLit {
                            lit: Lit::Int(n), ..
                        }) => {
                            quote_spanned!(span=> compare_constant::<__wyrd::Count>(#id, #op, &#lhs, __wyrd::from_count(#n)))
                        }
                        Expr::Lit(syn::ExprLit {
                            lit: Lit::Float(n), ..
                        }) => {
                            quote_spanned!(span=> compare_constant::<__wyrd::Level>(#id, #op, &#lhs, __wyrd::from_level(#n)))
                        }
                        _ => {
                            let rhs = self.expr(&e.right, &format!("{label}.rhs"))?;
                            quote_spanned!(span=> compare(#id, #op, &#lhs, &#rhs))
                        }
                    }
                }
            }
            Expr::If(e) => {
                let Some((_, other)) = &e.else_branch else {
                    return Err(Error::new_spanned(e, "a selection needs an `else` value"));
                };
                let no = match &**other {
                    Expr::Block(b) => branch(&b.block)?,
                    nested => nested,
                };
                let condition = self.expr(&e.cond, &format!("{label}.when"))?;
                let yes = self.expr(branch(&e.then_branch)?, &format!("{label}.yes"))?;
                let no = self.expr(no, &format!("{label}.no"))?;
                // Catalog Select uses a for false, b for true.
                quote_spanned!(span=> select(#id, &#condition, &#no, &#yes))
            }
            _ => return Err(Error::new_spanned(expr, "unsupported graph expression")),
        };
        self.next += 1;
        let wire = format_ident!("__node_{}", self.next);
        self.statements
            .extend(quote_spanned!(span=> let #wire = __c.#operation?;));
        Ok(quote!(#wire))
    }

    /// Inline rows carry their own priority order. For `last from`, the table
    /// supplies that order and the declaration maps each fact to a Boolean wire.
    pub(super) fn choice(&mut self, input: ParseStream, label: &str) -> Result<TokenStream> {
        word(input, "last")?;
        let id = self.id(label);
        let table = if starts(input, "from") {
            word(input, "from")?;
            Some(input.call(Path::parse_mod_style)?)
        } else {
            None
        };
        let body;
        braced!(body in input);
        let mut rows = Vec::new();
        let mut labels = BTreeSet::new();
        while !body.is_empty() {
            let span = body.span();
            if table.is_some() {
                let fact = body.call(Path::parse_mod_style)?;
                // A bare unknown variant would silently bind a catch-all pattern.
                if fact.get_ident().is_some() {
                    return Err(Error::new_spanned(
                        fact,
                        "expected a qualified fact such as `Fact::Ready`",
                    ));
                }
                body.parse::<Token![=>]>()?;
                let predicate =
                    self.expr(&body.parse()?, &format!("{label}.fact{}", rows.len()))?;
                rows.push(quote_spanned!(span=> #fact => &#predicate));
            } else {
                let key = if body.peek(Ident) && body.peek2(Token![:]) {
                    let key = body.parse::<Ident>()?;
                    body.parse::<Token![:]>()?;
                    if !labels.insert(key.to_string()) {
                        return Err(Error::new(key.span(), "duplicate branch label"));
                    }
                    key.to_string()
                } else {
                    rows.len().to_string()
                };
                let test = self.expr(&body.parse()?, &format!("{label}.{key}.when"))?;
                body.parse::<Token![=>]>()?;
                let value = self.expr(&body.parse()?, &format!("{label}.{key}.value"))?;
                rows.push(quote_spanned!(span=> (#key, &#test, &#value)));
            }
            body.parse::<Token![;]>()?;
        }
        input.parse::<Token![else]>()?;
        let fallback = self.expr(&input.parse()?, &format!("{label}.fallback"))?;
        Ok(if let Some(path) = table {
            quote!(__c.last_from(#id, &#fallback, #path, |__fact| match __fact { #(#rows),* })?)
        } else {
            quote!(__c.last(#id, &#fallback, &[#(#rows),*])?)
        })
    }
}
