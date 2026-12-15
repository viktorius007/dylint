//! Collect lint expectations before HIR drops attributes for unregistered lints.

use rustc_ast::{
    AssocItem, Attribute, Crate, FieldDef, ForeignItem, Item, Variant,
    visit::{self, AssocCtxt, Visitor},
};
use rustc_lint::{EarlyContext, EarlyLintPass};
use rustc_span::{Span, sym};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
};

#[derive(Default)]
pub struct Expectations {
    by_node: HashMap<Span, Vec<Span>>,
}

impl Expectations {
    pub fn at(&self, span: Span) -> &[Span] {
        self.by_node.get(&span).map_or(&[], Vec::as_slice)
    }

    fn record(&mut self, span: Span, attrs: &[Attribute]) {
        for attr in attrs.iter().filter(|attr| attr.has_name(sym::expect)) {
            // The resolver removes relative parents when recording definition source spans.
            self.by_node
                .entry(span.with_parent(None))
                .or_default()
                .push(attr.span);
        }
    }
}

pub struct Pass(pub Arc<Mutex<Expectations>>);

dylint_linting::impl_lint_pass!(Pass => []);

impl EarlyLintPass for Pass {
    fn check_crate(&mut self, _: &EarlyContext<'_>, krate: &Crate) {
        self.0.lock().unwrap().visit_crate(krate);
    }
}

impl<'ast> Visitor<'ast> for Expectations {
    fn visit_crate(&mut self, krate: &'ast Crate) {
        self.record(krate.spans.inner_span, &krate.attrs);
        visit::walk_crate(self, krate);
    }

    fn visit_item(&mut self, item: &'ast Item) {
        self.record(item.span, &item.attrs);
        visit::walk_item(self, item);
    }

    fn visit_foreign_item(&mut self, item: &'ast ForeignItem) {
        self.record(item.span, &item.attrs);
        visit::walk_item(self, item);
    }

    fn visit_assoc_item(&mut self, item: &'ast AssocItem, ctxt: AssocCtxt) {
        self.record(item.span, &item.attrs);
        visit::walk_assoc_item(self, item, ctxt);
    }

    fn visit_variant(&mut self, variant: &'ast Variant) {
        self.record(variant.span, &variant.attrs);
        visit::walk_variant(self, variant);
    }

    fn visit_field_def(&mut self, field: &'ast FieldDef) {
        self.record(field.span, &field.attrs);
        visit::walk_field_def(self, field);
    }
}
