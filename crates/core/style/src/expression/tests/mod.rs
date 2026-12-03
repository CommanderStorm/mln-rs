//! The expression module's contracts across its forms and functions that
//! the expression suite (tools/expression-test) can't show.

mod equality;
mod evaluate;
mod parse;

use crate::conversion::Convertible;
use crate::expression::{Expr, Functions, ParsingContext};

/// `json` parsed as an expression of any type, or its first error.
fn parse_expression(json: &serde_json::Value) -> Result<Expr, String> {
    let mut ctx = ParsingContext::new(&Functions::with_builtins());
    ctx.parse_expression(&Convertible::from(json), None)
        .ok_or_else(|| ctx.errors().first().map_or_else(|| "failed to parse".to_owned(), |e| e.message.clone()))
}
