//! A parsed, type-checked expression ([`Expr`]) and its evaluation.
//!
//! An `Expr` is a closed tree with a fixed set of node kinds. The parser
//! fixes every node's type, so evaluation is typed: a number-typed node
//! evaluates to an `f64` with [`Expr::eval_num`], a filter to a `bool` with
//! [`Expr::eval_bool`], and so on, without building a [`Value`] per node or
//! checking again what the parser proved. [`Expr::evaluate`] gives any node's
//! result as a `Value`, for callers whose type is only known at run time.

use std::borrow::Cow;
use std::fmt;
use std::hash::{Hash, Hasher};
use std::mem::discriminant;
use std::sync::Arc;

use crate::color::Color;
use crate::expression::forms::assertion::Assertion;
use crate::expression::forms::at::At;
use crate::expression::forms::case::Case;
use crate::expression::forms::coalesce::Coalesce;
use crate::expression::forms::coercion::Coercion;
use crate::expression::forms::collator::CollatorExpression;
use crate::expression::forms::comparison::Comparison;
use crate::expression::forms::compound::CompoundExpression;
use crate::expression::forms::distance::Distance;
use crate::expression::forms::format::FormatExpression;
use crate::expression::forms::format_section_override::FormatSectionOverride;
use crate::expression::forms::image::ImageExpression;
use crate::expression::forms::in_::In;
use crate::expression::forms::index_of::IndexOf;
use crate::expression::forms::interpolate::Interpolate;
use crate::expression::forms::let_::{Let, Var};
use crate::expression::forms::literal::Literal;
use crate::expression::forms::match_::Match;
use crate::expression::forms::number_format::NumberFormat;
use crate::expression::forms::semiliteral::Semiliteral;
use crate::expression::forms::slice::Slice;
use crate::expression::forms::step::Step;
use crate::expression::forms::within::Within;
use crate::expression::type_::Type;
use crate::expression::value::{Value, hash_value, type_of};
use crate::expression::{Dependency, EvalResult, EvaluationContext, EvaluationError, EvaluationResult};
use crate::feature::{Value as FeatureValue, ValueRef as FeatureValueRef};

/// The kinds of expression node. Each holds its own operands.
#[derive(Clone, PartialEq, mln_wire::Wire)]
pub(crate) enum Node {
    Literal(Box<Literal>),
    Compound(Box<CompoundExpression>),
    Assertion(Box<Assertion>),
    Coercion(Box<Coercion>),
    Comparison(Box<Comparison>),
    All(Box<[Expr]>),
    Any(Box<[Expr]>),
    At(Box<At>),
    In(Box<In>),
    IndexOf(Box<IndexOf>),
    Slice(Box<Slice>),
    Length(Box<Expr>),
    Case(Box<Case>),
    Coalesce(Box<Coalesce>),
    Match(Box<Match>),
    Step(Box<Step>),
    Interpolate(Box<Interpolate>),
    Let(Box<Let>),
    Var(Box<Var>),
    Collator(Box<CollatorExpression>),
    Format(Box<FormatExpression>),
    Image(Box<ImageExpression>),
    NumberFormat(Box<NumberFormat>),
    Within(Box<Within>),
    Distance(Box<Distance>),
    Semiliteral(Box<Semiliteral>),
    FormatSectionOverride(Box<FormatSectionOverride>),
}

/// A parsed, type-checked expression.
#[derive(Clone)]
pub struct Expr {
    node: Node,
    /// The inputs of the node and its operands.
    deps: Dependency,
}

/// An expression crosses as its node tree; its dependencies follow from it.
impl mln_wire::Wire for Expr {
    fn write(&self, w: &mut mln_wire::Writer<'_>) {
        self.node.write(w);
    }

    fn read(r: &mut mln_wire::Reader<'_>) -> Option<Self> {
        Node::read(r).map(Expr::new)
    }
}

impl PartialEq for Expr {
    fn eq(&self, other: &Self) -> bool {
        self.node == other.node
    }
}

impl fmt::Debug for Expr {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Expression({:?})", self.serialize())
    }
}

/// A result type that typed evaluation produces, so that the nodes that
/// pass on an operand's result (`case`, `match`, `step`, `let`, ...) are
/// written once.
pub(crate) trait Output<'e>: Sized {
    /// Evaluates `e`, whose type is this output's.
    fn eval(e: &'e Expr, cx: &EvaluationContext<'_>) -> EvalResult<Self>;

    /// Converts a value read at run time, from an array or a feature, say.
    fn from_value(value: Value) -> EvalResult<Self>;

    /// Converts a borrowed feature value without allocating a [`Value`], or
    /// returns `None` on type mismatch.
    fn from_feature(value: FeatureValueRef<'_>) -> Option<Self>;
}

fn wrong_type(expected: &str, value: &Value) -> EvaluationError {
    EvaluationError::new(format!(
        "Expected value to be of type {expected}, but found {} instead.",
        crate::expression::type_::to_string(&type_of(value))
    ))
}

impl<'e> Output<'e> for f64 {
    fn eval(e: &'e Expr, cx: &EvaluationContext<'_>) -> EvalResult<Self> {
        e.eval_num(cx)
    }
    fn from_value(value: Value) -> EvalResult<Self> {
        match value {
            Value::Number(n) => Ok(n),
            other => Err(wrong_type("number", &other)),
        }
    }
    fn from_feature(value: FeatureValueRef<'_>) -> Option<Self> {
        match value {
            FeatureValueRef::Double(n) => Some(n),
            FeatureValueRef::Uint(n) => Some(n as f64),
            FeatureValueRef::Int(n) => Some(n as f64),
            _ => None,
        }
    }
}

impl<'e> Output<'e> for bool {
    fn eval(e: &'e Expr, cx: &EvaluationContext<'_>) -> EvalResult<Self> {
        e.eval_bool(cx)
    }
    fn from_value(value: Value) -> EvalResult<Self> {
        match value {
            Value::Bool(b) => Ok(b),
            other => Err(wrong_type("boolean", &other)),
        }
    }
    fn from_feature(value: FeatureValueRef<'_>) -> Option<Self> {
        match value {
            FeatureValueRef::Bool(b) => Some(b),
            _ => None,
        }
    }
}

impl<'e> Output<'e> for Cow<'e, str> {
    fn eval(e: &'e Expr, cx: &EvaluationContext<'_>) -> EvalResult<Self> {
        e.eval_str(cx)
    }
    fn from_value(value: Value) -> EvalResult<Self> {
        match value {
            Value::String(s) => Ok(Cow::Owned(s)),
            other => Err(wrong_type("string", &other)),
        }
    }
    fn from_feature(value: FeatureValueRef<'_>) -> Option<Self> {
        match value {
            FeatureValueRef::String(s) => Some(Cow::Owned(s.to_owned())),
            _ => None,
        }
    }
}

impl<'e> Output<'e> for Color {
    fn eval(e: &'e Expr, cx: &EvaluationContext<'_>) -> EvalResult<Self> {
        e.eval_color(cx)
    }
    fn from_value(value: Value) -> EvalResult<Self> {
        match value {
            Value::Color(c) => Ok(c),
            other => Err(wrong_type("color", &other)),
        }
    }
    fn from_feature(_: FeatureValueRef<'_>) -> Option<Self> {
        None
    }
}

impl<'e> Output<'e> for Value {
    fn eval(e: &'e Expr, cx: &EvaluationContext<'_>) -> EvalResult<Self> {
        e.evaluate(cx)
    }
    fn from_value(value: Value) -> EvalResult<Self> {
        Ok(value)
    }
    fn from_feature(value: FeatureValueRef<'_>) -> Option<Self> {
        Some(crate::expression::value::from_feature_value_ref(value))
    }
}

/// Evaluates `e` for a typed caller whose node has no typed path of its own,
/// through its value.
fn via_value<'e, T: Output<'e>>(e: &Expr, cx: &EvaluationContext<'_>) -> EvalResult<T> {
    T::from_value(e.evaluate(cx)?)
}

impl Expr {
    pub(crate) fn new(node: Node) -> Self {
        let mut deps = node.own_dependencies();
        node.each_child(&mut |child| deps |= child.deps);
        Expr { node, deps }
    }

    pub(crate) fn node(&self) -> &Node {
        &self.node
    }

    /// A literal of `value`, typed as the value is.
    #[must_use]
    pub fn literal(value: Value) -> Self {
        Expr::new(Node::Literal(Box::new(Literal::new(value))))
    }

    /// `["all", ...]`.
    #[must_use]
    pub fn all(inputs: Vec<Expr>) -> Self {
        Expr::new(Node::All(inputs.into()))
    }

    /// `["any", ...]`.
    #[must_use]
    pub fn any(inputs: Vec<Expr>) -> Self {
        Expr::new(Node::Any(inputs.into()))
    }

    /// Whether the node's static type equals `ty`, without cloning `Type`.
    #[must_use]
    pub(crate) fn has_type(&self, ty: &Type) -> bool {
        match &self.node {
            Node::Literal(l) => l.ty() == ty,
            Node::Compound(c) => &c.overload().result == ty,
            Node::Assertion(a) => a.ty() == ty,
            Node::Coercion(c) => c.ty() == ty,
            Node::Comparison(_) | Node::All(_) | Node::Any(_) | Node::In(_) | Node::Within(_) => *ty == Type::Boolean,
            Node::At(a) => a.ty() == *ty,
            Node::IndexOf(_) | Node::Length(_) | Node::Distance(_) => *ty == Type::Number,
            Node::Slice(s) => s.ty() == *ty,
            Node::Case(c) => c.ty() == ty,
            Node::Coalesce(c) => c.ty() == ty,
            Node::Match(m) => m.ty() == ty,
            Node::Step(s) => s.ty() == ty,
            Node::Interpolate(i) => i.ty() == ty,
            Node::Let(l) => l.result().has_type(ty),
            Node::Var(v) => v.bound_expression().has_type(ty),
            Node::Collator(_) => *ty == Type::Collator,
            Node::Format(_) => *ty == Type::Formatted,
            Node::Image(_) => *ty == Type::Image,
            Node::NumberFormat(_) => *ty == Type::String,
            Node::Semiliteral(s) => s.ty() == *ty,
            Node::FormatSectionOverride(_) => *ty == Type::Color,
        }
    }

    /// The node's static type.
    #[must_use]
    pub fn ty(&self) -> Type {
        match &self.node {
            Node::Literal(l) => l.ty().clone(),
            Node::Compound(c) => c.overload().result.clone(),
            Node::Assertion(a) => a.ty().clone(),
            Node::Coercion(c) => c.ty().clone(),
            Node::Comparison(_) | Node::All(_) | Node::Any(_) | Node::In(_) | Node::Within(_) => Type::Boolean,
            Node::At(a) => a.ty(),
            Node::IndexOf(_) | Node::Length(_) | Node::Distance(_) => Type::Number,
            Node::Slice(s) => s.ty(),
            Node::Case(c) => c.ty().clone(),
            Node::Coalesce(c) => c.ty().clone(),
            Node::Match(m) => m.ty().clone(),
            Node::Step(s) => s.ty().clone(),
            Node::Interpolate(i) => i.ty().clone(),
            Node::Let(l) => l.result().ty(),
            Node::Var(v) => v.bound_expression().ty(),
            Node::Collator(_) => Type::Collator,
            Node::Format(_) => Type::Formatted,
            Node::Image(_) => Type::Image,
            Node::NumberFormat(_) => Type::String,
            Node::Semiliteral(s) => s.ty(),
            Node::FormatSectionOverride(_) => Type::Color,
        }
    }

    /// The inputs the expression depends on.
    #[must_use]
    pub fn dependencies(&self) -> Dependency {
        self.deps
    }

    /// Whether the expression depends on any of the inputs in `dep`.
    #[must_use]
    pub fn has(&self, dep: Dependency) -> bool {
        self.deps.intersects(dep)
    }

    /// Visits the node's operands, in the order the style specification
    /// writes them.
    pub fn each_child<'a>(&'a self, visit: &mut dyn FnMut(&'a Expr)) {
        self.node.each_child(visit);
    }

    /// The value of a literal, which callers can borrow; `None` for any
    /// other node.
    #[must_use]
    pub fn literal_value(&self) -> Option<&Value> {
        match &self.node {
            Node::Literal(l) => Some(l.value()),
            _ => None,
        }
    }

    /// The expression's name in the style specification.
    #[must_use]
    pub fn operator(&self) -> &str {
        match &self.node {
            Node::Literal(_) => "literal",
            Node::Compound(c) => c.overload().name(),
            Node::Assertion(a) => a.operator(),
            Node::Coercion(c) => c.operator(),
            Node::Comparison(c) => c.operator(),
            Node::All(_) => "all",
            Node::Any(_) => "any",
            Node::At(_) => "at",
            Node::In(_) => "in",
            Node::IndexOf(_) => "index-of",
            Node::Slice(_) => "slice",
            Node::Length(_) => "length",
            Node::Case(_) => "case",
            Node::Coalesce(_) => "coalesce",
            Node::Match(_) => "match",
            Node::Step(_) => "step",
            Node::Interpolate(i) => i.operator(),
            Node::Let(_) => "let",
            Node::Var(_) => "var",
            Node::Collator(_) => "collator",
            Node::Format(_) => "format",
            Node::Image(_) => "image",
            Node::NumberFormat(_) => "number-format",
            Node::Within(_) => "within",
            Node::Distance(_) => "distance",
            Node::Semiliteral(_) => "semiliteral",
            Node::FormatSectionOverride(_) => "format-section-override",
        }
    }

    /// The expression as the style specification's JSON, which parses back
    /// to an expression that evaluates alike.
    #[must_use]
    pub fn serialize(&self) -> FeatureValue {
        match &self.node {
            Node::Literal(l) => l.serialize(),
            Node::Compound(c) => c.serialize(),
            Node::Assertion(a) => a.serialize(),
            Node::Coercion(c) => c.serialize(),
            Node::Comparison(c) => c.serialize(),
            Node::Interpolate(i) => i.serialize(),
            Node::Step(s) => s.serialize(),
            Node::Match(m) => m.serialize(),
            Node::Let(l) => l.serialize(),
            Node::Var(v) => v.serialize(),
            Node::Collator(c) => c.serialize(),
            Node::Format(f) => f.serialize(),
            Node::Image(i) => i.serialize(),
            Node::NumberFormat(n) => n.serialize(),
            Node::Within(w) => w.serialize(),
            Node::Distance(d) => d.serialize(),
            Node::Semiliteral(s) => s.serialize(),
            Node::FormatSectionOverride(o) => o.serialize(),
            Node::All(_)
            | Node::Any(_)
            | Node::At(_)
            | Node::In(_)
            | Node::Length(_)
            | Node::Case(_)
            | Node::Coalesce(_)
            | Node::IndexOf(_)
            | Node::Slice(_) => self.default_serialize(),
        }
    }

    /// The operator followed by each operand, serialized.
    pub(crate) fn default_serialize(&self) -> FeatureValue {
        let mut serialized = vec![FeatureValue::String(self.operator().to_owned())];
        self.each_child(&mut |child| serialized.push(child.serialize()));
        FeatureValue::Array(serialized)
    }

    /// Statically analyzes the expression, enumerating its possible outputs.
    /// A `None` entry means the complete set is statically undecidable.
    #[must_use]
    pub fn possible_outputs(&self) -> Vec<Option<Value>> {
        match &self.node {
            Node::Literal(l) => vec![Some(l.value().clone())],
            Node::Compound(c) => {
                if c.overload().result == Type::Error {
                    Vec::new()
                } else {
                    vec![None]
                }
            }
            Node::All(_) | Node::Any(_) | Node::In(_) | Node::Comparison(_) | Node::Within(_) => {
                vec![Some(Value::Bool(true)), Some(Value::Bool(false))]
            }
            Node::Assertion(_)
            | Node::Coercion(_)
            | Node::Case(_)
            | Node::Coalesce(_)
            | Node::Match(_)
            | Node::Step(_) => {
                let mut result = Vec::new();
                match &self.node {
                    Node::Case(c) => c.each_output(&mut |e| result.extend(e.possible_outputs())),
                    Node::Match(m) => m.each_output(&mut |e| result.extend(e.possible_outputs())),
                    Node::Step(s) => s.each_output(&mut |e| result.extend(e.possible_outputs())),
                    _ => self.each_child(&mut |e| result.extend(e.possible_outputs())),
                }
                result
            }
            Node::Let(l) => l.result().possible_outputs(),
            _ => vec![None],
        }
    }

    /// Feeds `state` the expression's structure, so that equal expressions
    /// hash alike.
    pub fn hash_structure(&self, state: &mut dyn Hasher) {
        let mut state = state;
        discriminant(&self.node).hash(&mut state);
        match &self.node {
            Node::Literal(l) => hash_value(l.value(), state),
            Node::Compound(c) => c.overload().name().hash(&mut state),
            Node::Comparison(c) => c.operator().hash(&mut state),
            Node::Assertion(_) | Node::Coercion(_) => self.ty().hash(&mut state),
            Node::Var(v) => v.name().hash(&mut state),
            _ => {}
        }
        self.each_child(&mut |child| child.hash_structure(state));
    }

    /// The node as a compound expression, if it is one.
    pub(crate) fn as_compound(&self) -> Option<&CompoundExpression> {
        match &self.node {
            Node::Compound(c) => Some(c),
            _ => None,
        }
    }

    /// The operand and the literal of `["==", operand, literal]` (or with
    /// the literal first), when the expression is such an equality: it holds
    /// for a feature exactly when the operand evaluates to a value equal to
    /// the literal.
    #[must_use]
    pub fn as_equality(&self) -> Option<(&Expr, &Value)> {
        match &self.node {
            Node::Comparison(c) => c.as_equality(),
            _ => None,
        }
    }

    /// The property key if this expression is `["get", key]` with a literal
    /// string key.
    #[must_use]
    pub fn as_property_get(&self) -> Option<&str> {
        let compound = self.as_compound()?;
        let overload = compound.overload();
        if overload.role == crate::expression::functions::Role::FeatureProperty && overload.result == Type::Value {
            compound.args()[0].literal_value()?.as_str()
        } else {
            None
        }
    }

    /// The node as an `interpolate` expression, if it is one.
    #[must_use]
    pub fn as_interpolate(&self) -> Option<&Interpolate> {
        match &self.node {
            Node::Interpolate(i) => Some(i),
            _ => None,
        }
    }

    /// The node as a `format` expression, if it is one.
    #[must_use]
    pub fn as_format(&self) -> Option<&FormatExpression> {
        match &self.node {
            Node::Format(f) => Some(f),
            _ => None,
        }
    }

    /// The node as a `format-section-override`, if it is one.
    #[must_use]
    pub fn as_format_section_override(&self) -> Option<&FormatSectionOverride> {
        match &self.node {
            Node::FormatSectionOverride(o) => Some(o),
            _ => None,
        }
    }

    /// Evaluates the expression to a value of its type.
    pub fn evaluate(&self, cx: &EvaluationContext<'_>) -> EvaluationResult {
        match &self.node {
            Node::Literal(l) => Ok(l.value().clone()),
            Node::Compound(c) => c.evaluate(cx),
            Node::Assertion(a) => a.evaluate(cx),
            Node::Coercion(c) => c.evaluate(cx),
            Node::Comparison(c) => c.eval_bool(cx).map(Value::Bool),
            Node::All(_) | Node::Any(_) | Node::In(_) | Node::Within(_) => self.eval_bool(cx).map(Value::Bool),
            Node::IndexOf(_) | Node::Length(_) | Node::Distance(_) => self.eval_num(cx).map(Value::Number),
            Node::NumberFormat(_) => self.eval_str(cx).map(|s| Value::String(s.into_owned())),
            Node::FormatSectionOverride(_) => self.eval_color(cx).map(Value::Color),
            Node::At(a) => a.evaluate(cx),
            Node::Slice(s) => s.evaluate(cx),
            Node::Case(c) => c.eval::<Value>(cx),
            Node::Coalesce(c) => c.evaluate(cx),
            Node::Match(m) => m.eval::<Value>(cx),
            Node::Step(s) => s.eval::<Value>(cx),
            Node::Interpolate(i) => i.evaluate(cx),
            Node::Let(l) => l.result().evaluate(cx),
            Node::Var(v) => v.bound_expression().evaluate(cx),
            Node::Collator(c) => c.evaluate(cx),
            Node::Format(f) => f.evaluate(cx),
            Node::Image(i) => i.evaluate(cx),
            Node::Semiliteral(s) => s.evaluate(cx),
        }
    }

    /// Evaluates through the typed evaluation of the expression's type
    /// ([`eval_num`](Self::eval_num), [`eval_bool`](Self::eval_bool), ...),
    /// giving its result as a value, or through [`evaluate`](Self::evaluate)
    /// for the other types. Wherever `evaluate` gives a value of the type,
    /// this gives the same value.
    pub fn evaluate_typed(&self, cx: &EvaluationContext<'_>) -> EvaluationResult {
        if self.has_type(&Type::Number) {
            self.eval_num(cx).map(Value::Number)
        } else if self.has_type(&Type::Boolean) {
            self.eval_bool(cx).map(Value::Bool)
        } else if self.has_type(&Type::String) {
            self.eval_str(cx).map(|s| Value::String(s.into_owned()))
        } else if self.has_type(&Type::Color) {
            self.eval_color(cx).map(Value::Color)
        } else {
            self.evaluate(cx)
        }
    }

    /// [`evaluate`](Self::evaluate), borrowing a literal's value instead of
    /// cloning it.
    pub(crate) fn evaluate_ref<'e>(&'e self, cx: &EvaluationContext<'_>) -> EvalResult<Cow<'e, Value>> {
        match &self.node {
            Node::Literal(l) => Ok(Cow::Borrowed(l.value())),
            _ => self.evaluate(cx).map(Cow::Owned),
        }
    }

    /// Evaluates a number-typed expression.
    pub fn eval_num(&self, cx: &EvaluationContext<'_>) -> EvalResult<f64> {
        match &self.node {
            Node::Literal(l) => match l.value() {
                Value::Number(n) => Ok(*n),
                other => f64::from_value(other.clone()),
            },
            Node::Compound(c) => c.eval_num(cx),
            Node::Assertion(a) => a.eval_num(cx),
            Node::Coercion(c) => c.eval_num(cx),
            Node::Case(c) => c.eval(cx),
            Node::Match(m) => m.eval(cx),
            Node::Step(s) => s.eval(cx),
            Node::Coalesce(c) => c.eval_typed(cx, &Type::Number),
            Node::Interpolate(i) => i.eval_num(cx),
            Node::Let(l) => l.result().eval_num(cx),
            Node::Var(v) => v.bound_expression().eval_num(cx),
            Node::Length(input) => crate::expression::forms::length::evaluate(input, cx),
            Node::IndexOf(i) => i.eval_num(cx),
            Node::Distance(d) => d.eval_num(cx),
            _ => via_value(self, cx),
        }
    }

    /// Evaluates a boolean-typed expression, such as a filter.
    pub fn eval_bool(&self, cx: &EvaluationContext<'_>) -> EvalResult<bool> {
        match &self.node {
            Node::Literal(l) => match l.value() {
                Value::Bool(b) => Ok(*b),
                other => bool::from_value(other.clone()),
            },
            Node::Compound(c) => c.eval_bool(cx),
            Node::Comparison(c) => c.eval_bool(cx),
            Node::All(inputs) => {
                for input in inputs {
                    if !input.eval_bool(cx)? {
                        return Ok(false);
                    }
                }
                Ok(true)
            }
            Node::Any(inputs) => {
                for input in inputs {
                    if input.eval_bool(cx)? {
                        return Ok(true);
                    }
                }
                Ok(false)
            }
            Node::Assertion(a) => a.eval_bool(cx),
            Node::Coercion(c) => c.eval_bool(cx),
            Node::Case(c) => c.eval(cx),
            Node::Match(m) => m.eval(cx),
            Node::Step(s) => s.eval(cx),
            Node::Coalesce(c) => c.eval_typed(cx, &Type::Boolean),
            Node::Let(l) => l.result().eval_bool(cx),
            Node::Var(v) => v.bound_expression().eval_bool(cx),
            Node::In(i) => i.eval_bool(cx),
            Node::Within(w) => Ok(w.eval_bool(cx)),
            _ => via_value(self, cx),
        }
    }

    /// Evaluates a string-typed expression, borrowing a literal's string.
    pub fn eval_str<'e>(&'e self, cx: &EvaluationContext<'_>) -> EvalResult<Cow<'e, str>> {
        match &self.node {
            Node::Literal(l) => match l.value() {
                Value::String(s) => Ok(Cow::Borrowed(s)),
                other => Cow::from_value(other.clone()),
            },
            Node::Compound(c) => c.eval_str(cx),
            Node::Assertion(a) => a.eval_str(cx),
            Node::Coercion(c) => c.eval_str(cx),
            Node::Case(c) => c.eval(cx),
            Node::Match(m) => m.eval(cx),
            Node::Step(s) => s.eval(cx),
            Node::Coalesce(c) => c.eval_typed(cx, &Type::String),
            Node::Let(l) => l.result().eval_str(cx),
            Node::Var(v) => v.bound_expression().eval_str(cx),
            Node::NumberFormat(n) => n.eval_str(cx).map(Cow::Owned),
            _ => via_value(self, cx),
        }
    }

    /// Evaluates a color-typed expression.
    pub fn eval_color(&self, cx: &EvaluationContext<'_>) -> EvalResult<Color> {
        match &self.node {
            Node::Literal(l) => match l.value() {
                Value::Color(c) => Ok(*c),
                other => Color::from_value(other.clone()),
            },
            Node::Compound(c) => c.eval_color(cx),
            Node::Coercion(c) => c.eval_color(cx),
            Node::Case(c) => c.eval(cx),
            Node::Match(m) => m.eval(cx),
            Node::Step(s) => s.eval(cx),
            Node::Coalesce(c) => c.eval_typed(cx, &Type::Color),
            Node::Interpolate(i) => i.eval_color(cx),
            Node::Let(l) => l.result().eval_color(cx),
            Node::Var(v) => v.bound_expression().eval_color(cx),
            Node::FormatSectionOverride(o) => o.eval_color(cx),
            _ => via_value(self, cx),
        }
    }
}

impl Node {
    /// The inputs the node itself reads, apart from its operands'.
    fn own_dependencies(&self) -> Dependency {
        match self {
            Node::Compound(c) => c.overload().dependencies,
            Node::Let(_) => Dependency::BIND,
            Node::Var(v) => Dependency::VAR | v.bound_expression().deps,
            Node::Collator(_) | Node::Within(_) | Node::Distance(_) => Dependency::FEATURE,
            Node::Image(_) => Dependency::IMAGE,
            Node::FormatSectionOverride(_) => Dependency::OVERRIDE | Dependency::FEATURE,
            _ => Dependency::NONE,
        }
    }

    fn each_child<'a>(&'a self, visit: &mut dyn FnMut(&'a Expr)) {
        match self {
            Node::Literal(_) | Node::Var(_) | Node::Within(_) | Node::Distance(_) => {}
            Node::FormatSectionOverride(o) => o.each_child(visit),
            Node::Compound(c) => c.args().iter().for_each(visit),
            Node::Assertion(a) => a.inputs().iter().for_each(visit),
            Node::Coercion(c) => c.inputs().iter().for_each(visit),
            Node::Comparison(c) => c.each_child(visit),
            Node::All(inputs) | Node::Any(inputs) => inputs.iter().for_each(visit),
            Node::At(a) => a.each_child(visit),
            Node::In(i) => i.each_child(visit),
            Node::IndexOf(i) => i.each_child(visit),
            Node::Slice(s) => s.each_child(visit),
            Node::Length(input) => visit(input),
            Node::Case(c) => c.each_child(visit),
            Node::Coalesce(c) => c.args().iter().for_each(visit),
            Node::Match(m) => m.each_child(visit),
            Node::Step(s) => s.each_child(visit),
            Node::Interpolate(i) => i.each_child(visit),
            Node::Let(l) => l.each_child(visit),
            Node::Collator(c) => c.each_child(visit),
            Node::Format(f) => f.each_child(visit),
            Node::Image(i) => visit(i.image_id()),
            Node::NumberFormat(n) => n.each_child(visit),
            Node::Semiliteral(s) => s.elements().iter().for_each(visit),
        }
    }
}

/// A bound expression shared by a `let`'s scope and its `var`s.
pub(crate) type SharedExpr = Arc<Expr>;
