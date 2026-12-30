//! ESM statement/expression lowering: JS AST → Rust code strings.
//!
//! This module takes SWC `Stmt` and `Expr` nodes and produces equivalent Rust
//! source text. It is intentionally a "best effort" structural lowering: JS
//! semantics that have no Rust equivalent return an explicit unsupported
//! value instead of panicking in generated code.

use std::collections::HashSet;
use swc_ecma_ast::*;

/// Class-body context carried while lowering a single function/method body.
///
/// Set when lowering inside a class member (constructor, method, getter,
/// setter, static block, field initializer) so `this`, `super`, and private
/// `#name` references lower correctly.
#[derive(Clone, Debug, Default)]
pub struct ClassScope {
    /// Sanitized class name used only for generated Rust symbol names.
    pub class_name: String,
    /// Rust expression evaluating to this class's Core brand object.
    pub brand: String,
    /// Rust expression evaluating to the parent class `Value` (for `extends`).
    pub parent: Option<String>,
    /// Whether the current member is static (`super` then reads the parent
    /// class object instead of its prototype).
    pub is_static: bool,
}

/// Context carried while lowering a single function/method body.
pub struct LowerCtx {
    indent: usize,
    /// local name → bundled name (for cross-module references).
    pub renames: Vec<(String, String)>,
    dynamic_values: bool,
    temp_index: usize,
    value_bindings: HashSet<String>,
    known_values: HashSet<String>,
    /// Local names that refer to classes (own or imported). References lower
    /// to a call of the class accessor (`X()`), which yields the class Value.
    class_names: HashSet<String>,
    /// Local names bound by `import * as ns from ...`. References lower to a
    /// call of the namespace accessor (`ns()`), which yields the lazily built
    /// namespace object Value.
    namespace_names: HashSet<String>,
    /// What `this` lowers to in the current scope (`__this` inside classes).
    this_name: Option<String>,
    /// Active class-body scope, if any.
    class_scope: Option<ClassScope>,
    /// Stack of try-flow enum names for enclosing `try` blocks (innermost
    /// last). While non-empty, `return` lowers to an early-return variant of
    /// the innermost try's flow enum so `finally` still runs; the enum value
    /// is re-thrown/propagated after the finally block. Cleared when entering
    /// a nested function closure (returns there target the closure itself).
    try_flow_stack: Vec<String>,
    /// Function-scoped `var` names hoisted to the top of the fn body being
    /// lowered (JS var hoisting): pre-declared there as `Undefined`, and
    /// `var x = ...` lowers to `x = ...` (assignment, not shadowing).
    hoisted_vars: HashSet<String>,
    /// Names of nested fn declarations emitted as Rust fn items taking
    /// `(__args: Vec<Value>)`. Value positions wrap them as
    /// `Value::function(...)`; call positions invoke them with `vec![args]`.
    fn_item_names: HashSet<String>,
    /// Locals lowered as `Rc<RefCell<Value>>` (captured by a closure AND
    /// assigned somewhere — see `scope_analysis::CaptureInfo::boxed_names`).
    /// Declarations, reads, and writes of these names all go through the
    /// cell, so `Fn` closures can mutate captures with JS live-binding
    /// semantics. Inherited by child (closure) contexts; over-approximated by
    /// name, which is sound (all uses of a boxed name are consistent).
    boxed: HashSet<String>,
    /// Rust labels of enclosing loops (innermost last) for `break`/`continue`
    /// emission. Cleared when crossing a fn/closure boundary.
    loop_labels: Vec<String>,
    /// Rust labels of enclosing breakable constructs (loops and switch
    /// blocks, innermost last) for `break` emission.
    break_labels: Vec<String>,
    /// JS label name → Rust label for labeled statements in scope.
    named_labels: Vec<(String, String)>,
    /// Subset of `named_labels` that target loops and are therefore legal
    /// `continue` destinations in Rust as well as JavaScript.
    named_loop_labels: Vec<(String, String)>,
    /// A JS label to attach to the next loop lowered (set by Stmt::Labeled).
    pending_loop_label: Option<String>,
}

impl LowerCtx {
    pub fn new(renames: Vec<(String, String)>) -> Self {
        Self {
            indent: 2,
            renames,
            dynamic_values: false,
            temp_index: 0,
            value_bindings: HashSet::new(),
            known_values: HashSet::new(),
            class_names: HashSet::new(),
            namespace_names: HashSet::new(),
            this_name: None,
            class_scope: None,
            try_flow_stack: Vec::new(),
            hoisted_vars: HashSet::new(),
            fn_item_names: HashSet::new(),
            boxed: HashSet::new(),
            loop_labels: Vec::new(),
            break_labels: Vec::new(),
            named_labels: Vec::new(),
            named_loop_labels: Vec::new(),
            pending_loop_label: None,
        }
    }

    pub fn new_dynamic(renames: Vec<(String, String)>) -> Self {
        Self {
            indent: 2,
            renames,
            dynamic_values: true,
            temp_index: 0,
            value_bindings: HashSet::new(),
            known_values: HashSet::new(),
            class_names: HashSet::new(),
            namespace_names: HashSet::new(),
            this_name: None,
            class_scope: None,
            try_flow_stack: Vec::new(),
            hoisted_vars: HashSet::new(),
            fn_item_names: HashSet::new(),
            boxed: HashSet::new(),
            loop_labels: Vec::new(),
            break_labels: Vec::new(),
            named_labels: Vec::new(),
            named_loop_labels: Vec::new(),
            pending_loop_label: None,
        }
    }

    pub fn new_dynamic_with_bindings(
        renames: Vec<(String, String)>,
        value_bindings: HashSet<String>,
    ) -> Self {
        Self {
            indent: 2,
            renames,
            dynamic_values: true,
            temp_index: 0,
            value_bindings,
            known_values: HashSet::new(),
            class_names: HashSet::new(),
            namespace_names: HashSet::new(),
            this_name: None,
            class_scope: None,
            try_flow_stack: Vec::new(),
            hoisted_vars: HashSet::new(),
            fn_item_names: HashSet::new(),
            boxed: HashSet::new(),
            loop_labels: Vec::new(),
            break_labels: Vec::new(),
            named_labels: Vec::new(),
            named_loop_labels: Vec::new(),
            pending_loop_label: None,
        }
    }

    /// Mark local names that refer to classes (references lower to `X()`).
    pub fn with_classes(mut self, class_names: HashSet<String>) -> Self {
        self.class_names = class_names;
        self
    }

    /// Mark local names bound by `import * as ns` (references lower to the
    /// namespace accessor call `ns_fn()`, yielding the namespace object).
    pub fn with_namespaces(mut self, namespace_names: HashSet<String>) -> Self {
        self.namespace_names = namespace_names;
        self
    }

    /// Enter a normal JavaScript function call scope with dynamic `this`.
    pub fn with_function_this(mut self) -> Self {
        self.this_name = Some("__this".to_string());
        self
    }

    /// Enter a class member scope: `this` becomes `__this`, `super` and
    /// private `#name` references resolve per the given scope.
    pub fn with_class_scope(mut self, scope: ClassScope) -> Self {
        self.this_name = Some("__this".to_string());
        self.class_scope = Some(scope);
        self
    }

    /// A dynamic child context inheriting names, class bindings, and class
    /// scope (used for closures, class-expression members, etc.).
    fn child_dynamic_ctx(&self) -> Self {
        let mut ctx =
            LowerCtx::new_dynamic_with_bindings(self.renames.clone(), self.value_bindings.clone());
        ctx.class_names = self.class_names.clone();
        ctx.namespace_names = self.namespace_names.clone();
        ctx.this_name = self.this_name.clone();
        ctx.class_scope = self.class_scope.clone();
        ctx.fn_item_names = self.fn_item_names.clone();
        // Boxed (Rc<RefCell>) bindings keep their cell-based form across the
        // closure boundary — the capture prologue clones the Rc, so the
        // closure shares the same cell as the enclosing scope.
        ctx.boxed = self.boxed.clone();
        // break/continue labels do not cross fn/closure boundaries (the child
        // body is a new Rust closure).
        ctx
    }
    fn pad(&self) -> String {
        " ".repeat(self.indent)
    }

    /// Take the pending JS loop label (set by Stmt::Labeled) or mint a fresh
    /// Rust label for a loop/switch being lowered. Loop labels make
    /// `break`/`continue` inside labeled blocks (notably `switch`) legal
    /// Rust and give JS labeled statements a target.
    fn take_loop_label(&mut self) -> String {
        if let Some(label) = self.pending_loop_label.take() {
            return label;
        }
        let index = self.temp_index;
        self.temp_index += 1;
        format!("__lp{index}")
    }

    /// Lower a statement as a loop body with the given labels active for
    /// `break`/`continue` emission. For `for`/`do-while` loops the continue
    /// target is a labeled block wrapping the body (so `continue` still runs
    /// the update/test, matching JS); for `while`/`for-in`/`for-of` it is the
    /// loop's own label.
    fn lower_loop_body(&mut self, body: &Stmt, break_label: &str, continue_label: &str) -> String {
        self.break_labels.push(break_label.to_string());
        self.loop_labels.push(continue_label.to_string());
        let out = self.lower_stmt(body);
        self.break_labels.pop();
        self.loop_labels.pop();
        out
    }

    fn resolve_name(&self, name: &str) -> String {
        // A local binding (param/hoisted/local/capture) shadows any import or
        // module-level mapping with the same name — never route those through
        // the `{bundled}_get` cell accessor.
        if self.dynamic_values && self.known_values.contains(name) {
            return name.to_string();
        }
        let has_mapping = self.renames.iter().any(|(local, _)| local == name);
        let resolved = self
            .renames
            .iter()
            .find(|(local, _)| local == name)
            .map(|(_, bundled)| {
                if !self.dynamic_values || self.value_bindings.contains(name) {
                    bundled.clone()
                } else {
                    sanitize_ident(name)
                }
            })
            .unwrap_or_else(|| name.to_string());
        if self.dynamic_values && self.value_bindings.contains(name) && has_mapping {
            format!("{resolved}_get()")
        } else {
            resolved
        }
    }

    /// Resolve a JS identifier. `original` is the source spelling (used for
    /// global lookup and implicit-global property keys); the Rust binding
    /// key is [`binding_rust_ident`] so a local named `String` does not
    /// become the property `"String_"`.
    fn resolve_js_value(&self, original: &str) -> String {
        self.resolve_value_with(&binding_rust_ident(original), original)
    }

    fn resolve_js_name(&self, original: &str) -> String {
        self.resolve_name(&binding_rust_ident(original))
    }

    fn resolve_value_with(&self, name: &str, js_name: &str) -> String {
        let resolved = self.resolve_name(name);
        if self.dynamic_values && self.known_values.contains(name) {
            if self.boxed.contains(name) {
                // Rc<RefCell<Value>> local: read through the shared cell.
                Self::boxed_read(&resolved)
            } else {
                format!("{resolved}.clone()")
            }
        } else if self.class_names.contains(name) {
            // Class reference: call the class accessor to get the class Value.
            format!("{resolved}()")
        } else if self.namespace_names.contains(name) {
            // `import * as ns` reference: call the namespace accessor to get
            // the lazily built namespace object Value.
            format!("{resolved}()")
        } else if self.fn_item_names.contains(name) {
            // Nested fn item (`fn name(__args)`): wrap as a callable Value.
            format!("w3cos_core::Value::function(move |_this, __args| {name}(__args))")
        } else if self.dynamic_values
            && self.renames.iter().any(|(local, _)| local == name)
            && !self.value_bindings.contains(name)
        {
            // Top-level JS function declarations are objects with stable
            // identity: properties written through `Fn.prototype` must be
            // visible to a later `new Fn()`. The generated `_value()`
            // accessor interns that callable instead of allocating a fresh
            // Value for every reference.
            format!("{resolved}_value()")
        } else if self.dynamic_values
            && !self.renames.iter().any(|(local, _)| local == name)
            && let Some(global) = global_value_expr(js_name)
        {
            // Unshadowed JS global: jsdom bridge or a core builtin facade.
            // `name` is the escaped Rust binding (`String` → `String_`);
            // `js_name` is the source spelling.
            global
        } else if self.dynamic_values && !self.is_name_shadowed(name) {
            // Browser bundles frequently feature-detect optional globals.
            // Resolve every otherwise-unbound name through the Window
            // environment record instead of maintaining package-specific
            // allowlists in the compiler. The property key is the JS
            // spelling, not the escaped Rust identifier.
            format!(
                "w3cos_core::intrinsics::get_property(&w3cos_runtime::jsdom::window_value(), &w3cos_core::Value::string({js_name:?}))"
            )
        } else {
            resolved
        }
    }

    /// True when `name` is bound locally (parameter/local binding) or via an
    /// import/module-level symbol — i.e. it must NOT resolve to a JS global.
    fn is_name_shadowed(&self, name: &str) -> bool {
        self.known_values.contains(name) || self.renames.iter().any(|(local, _)| local == name)
    }

    /// Lower a bare identifier reference (used by codegen for alias targets
    /// that are not module-local bindings, e.g. globals).
    pub fn lower_ident(&self, name: &str) -> String {
        let key = binding_rust_ident(name);
        // Bindings are recorded under the escaped spelling, so a local
        // `String` (`String_`) must win over the global of the source name.
        if self.dynamic_values
            && !self.is_name_shadowed(name)
            && !self.is_name_shadowed(&key)
            && let Some(global) = global_value_expr(name)
        {
            return global;
        }
        self.resolve_value_with(&key, name)
    }

    /// Produce a stable suffix for generated Rust functions that implement a
    /// private member. This is never exposed as a JavaScript property key.
    pub(crate) fn private_symbol_suffix(class_name: &str, name: &PrivateName) -> String {
        format!("{class_name}_{}", atom_str(&name.name))
    }

    fn private_brand(&self) -> String {
        self.class_scope
            .as_ref()
            .map(|scope| scope.brand.clone())
            .unwrap_or_else(|| "w3cos_core::Value::Undefined".to_string())
    }

    /// The literal form of a property key, when statically known.
    pub(crate) fn key_literal(&self, key: &PropName) -> Option<String> {
        match key {
            PropName::Ident(ident) => Some(ident.sym.to_string()),
            PropName::Str(value) => Some(wtf8_to_string(&value.value)),
            PropName::Num(value) => Some(value.value.to_string()),
            PropName::BigInt(value) => Some(value.value.to_string()),
            PropName::Computed(_) => None,
        }
    }

    /// A `&str`-compatible key argument for `get_property`/`set_property`,
    /// with an optional convention prefix (`__w3cos_getter_` etc.).
    pub(crate) fn key_arg(&self, prefix: &str, key: &PropName) -> String {
        match self.key_literal(key) {
            Some(name) => format!("{:?}", format!("{prefix}{name}")),
            None => {
                let PropName::Computed(computed) = key else {
                    unreachable!("key_literal covers all non-computed keys")
                };
                let expr = self.lower_expr(&computed.expr);
                if prefix.is_empty() {
                    format!("&{expr}.to_js_string()")
                } else {
                    format!("&format!(\"{prefix}{{}}\", {expr}.to_js_string())")
                }
            }
        }
    }

    /// The Rust expression `this` lowers to in the current scope.
    fn this_expr(&self) -> String {
        self.this_name
            .clone()
            .unwrap_or_else(|| "w3cos_core::Value::Undefined".to_string())
    }

    /// True when a nested closure emitted here must also capture `__parent`:
    /// we're inside a class-expression member (`__parent` is a captured
    /// local there) and the closure may call `super.*`/`super(...)`.
    fn needs_parent_capture(&self) -> bool {
        self.known_values.contains("__parent")
            && matches!(
                self.class_scope.as_ref().and_then(|s| s.parent.as_deref()),
                Some("__parent")
            )
    }

    /// Append `__parent` to a closure capture list when [`Self::needs_parent_capture`].
    fn push_parent_capture(&self, captures: &mut Vec<String>) {
        if self.needs_parent_capture() && !captures.iter().any(|name| name == "__parent") {
            captures.push("__parent".to_string());
            captures.sort();
        }
    }

    pub fn bind_patterns(&mut self, patterns: &[Pat]) {
        for pattern in patterns {
            collect_pattern_names(pattern, &mut self.known_values);
        }
    }

    /// Enter a function-body scope: compute which of the body's locals are
    /// captured by a closure AND assigned (see `scope_analysis`) and union
    /// them into `self.boxed`. Returns the previous set — pass it to
    /// [`Self::leave_fn_scope`] when the body is lowered on `self` directly
    /// (nested fn-item form); child-context users can ignore it.
    pub fn enter_fn_scope(&mut self, params: &[Pat], body: &[Stmt]) -> HashSet<String> {
        let info = crate::scope_analysis::analyze_fn_body(params, body);
        // The analysis reports raw JS names; the lowering tracks sanitized
        // Rust identifiers (e.g. `x$1` → `x_d1`) — align before storing.
        let own: HashSet<String> = info
            .boxed_names()
            .into_iter()
            .map(|name| binding_rust_ident(&name))
            .collect();
        let union: HashSet<String> = self.boxed.union(&own).cloned().collect();
        std::mem::replace(&mut self.boxed, union)
    }

    /// Restore the boxed set saved by [`Self::enter_fn_scope`].
    pub fn leave_fn_scope(&mut self, saved: HashSet<String>) {
        self.boxed = saved;
    }

    /// True when `name` is lowered as `Rc<RefCell<Value>>` in this scope.
    fn is_boxed(&self, name: &str) -> bool {
        self.dynamic_values && self.boxed.contains(name)
    }

    /// Read a boxed local (`Rc<RefCell<Value>>`) as a `Value`.
    pub(crate) fn boxed_read(name: &str) -> String {
        format!("(*{name}.borrow()).clone()")
    }

    /// Write a boxed local through its cell.
    pub(crate) fn boxed_write(name: &str, value: &str) -> String {
        format!("*{name}.borrow_mut() = {value};")
    }

    /// `let` binding text for a (possibly boxed) local: plain locals get
    /// `let mut` (JS bindings are all reassignable); boxed ones get the
    /// `Rc<RefCell<Value>>` cell shared with capturing closures.
    fn bind_local(&self, name: &str, value: &str) -> String {
        if self.is_boxed(name) {
            format!("let {name} = std::rc::Rc::new(std::cell::RefCell::new({value}));")
        } else {
            format!("let mut {name} = {value};")
        }
    }

    /// The `x.is_undefined()` test for default-value fixups — reads through
    /// the cell for boxed (Rc<RefCell>) names.
    fn undefined_check(&self, name: &str) -> String {
        if self.is_boxed(name) {
            format!("{name}.borrow().is_undefined()")
        } else {
            format!("{name}.is_undefined()")
        }
    }

    /// Statement assigning an already-declared local — writes through the
    /// cell for boxed (Rc<RefCell>) names.
    fn assign_local(&self, name: &str, source: &str) -> String {
        if self.is_boxed(name) {
            Self::boxed_write(name, source)
        } else {
            format!("{name} = {source};")
        }
    }

    /// Pre-declare function-scoped `var` bindings at the top of a fn body
    /// (JS var hoisting) and return the prologue code. Every `var` name found
    /// anywhere in the body (including nested blocks/loops/try bodies, but
    /// not nested fns) becomes `let mut name = Undefined;` here, and the
    /// actual `var x = ...` statements then lower to assignments, so closures
    /// created before the declaration line capture the same binding.
    pub fn hoist_fn_body_vars(&mut self, body: &[Stmt]) -> String {
        if !self.dynamic_values {
            return String::new();
        }
        let mut names = HashSet::new();
        collect_hoisted_var_names(body, &mut names);
        // Fn declarations that will take the Rust fn-item form (self-
        // recursive but capture-free) must NOT be shadowed by a predeclared
        // local — the fn item is already visible throughout the block.
        for stmt in body {
            if let Stmt::Decl(Decl::Fn(f)) = stmt {
                let name = binding_rust_ident(&f.ident.sym.to_string());
                let fbody: &[Stmt] = f
                    .function
                    .body
                    .as_ref()
                    .map(|b| b.stmts.as_slice())
                    .unwrap_or_default();
                let pats: Vec<Pat> = f.function.params.iter().map(|p| p.pat.clone()).collect();
                let param_names = pattern_names(&pats);
                let outer: HashSet<String> = self
                    .known_values
                    .difference(&param_names)
                    .cloned()
                    .collect();
                if stmts_reference_ident(fbody, &name)
                    && !stmts_reference_any_ident(fbody, &outer)
                    && !stmts_reference_ident(fbody, "arguments")
                {
                    names.remove(&name);
                }
            }
        }
        let mut names: Vec<String> = names.into_iter().collect();
        names.sort();
        let mut prologue = String::new();
        for name in names {
            // Params and already-bound locals are not re-declared.
            if self.known_values.contains(&name) {
                continue;
            }
            if self.is_boxed(&name) {
                prologue.push_str(&format!(
                    "let {name} = std::rc::Rc::new(std::cell::RefCell::new(w3cos_core::Value::Undefined)); "
                ));
            } else {
                prologue.push_str(&format!("let mut {name} = w3cos_core::Value::Undefined; "));
            }
            self.known_values.insert(name.clone());
            self.hoisted_vars.insert(name);
        }
        prologue
    }

    pub fn lower_stmts(&mut self, stmts: &[Stmt]) -> String {
        stmts
            .iter()
            .map(|s| self.lower_stmt(s))
            .collect::<Vec<_>>()
            .join("\n")
    }

    pub fn lower_stmt(&mut self, stmt: &Stmt) -> String {
        match stmt {
            Stmt::Expr(expr_stmt) => {
                let e = self.lower_expr(&expr_stmt.expr);
                format!("{}{};", self.pad(), e)
            }
            Stmt::Return(ret) => match &ret.arg {
                Some(expr) => {
                    if self.dynamic_values
                        && let Some(flow) = self.try_flow_stack.last()
                    {
                        // Early return inside a `try`: wrap in the try's flow
                        // enum so the finally block runs before propagating.
                        return format!(
                            "{}return {}::Return({});",
                            self.pad(),
                            flow,
                            self.lower_expr(expr)
                        );
                    }
                    format!("{}return {};", self.pad(), self.lower_expr(expr))
                }
                None if self.dynamic_values => {
                    if let Some(flow) = self.try_flow_stack.last() {
                        return format!(
                            "{}return {}::Return(w3cos_core::Value::Undefined);",
                            self.pad(),
                            flow
                        );
                    }
                    format!("{}return w3cos_core::Value::Undefined;", self.pad())
                }
                None => format!("{}return;", self.pad()),
            },
            Stmt::Decl(decl) => self.lower_decl(decl),
            Stmt::Block(block) => {
                let outer_values = self.known_values.clone();
                let mut out = format!("{}{{\n", self.pad());
                self.indent += 4;
                for s in &block.stmts {
                    out.push_str(&self.lower_stmt(s));
                    out.push('\n');
                }
                self.indent -= 4;
                self.known_values = outer_values;
                out.push_str(&format!("{}}}", self.pad()));
                out
            }
            Stmt::If(if_stmt) => self.lower_if(if_stmt),
            Stmt::For(for_stmt) => self.lower_for(for_stmt),
            Stmt::While(while_stmt) => {
                let test = self.lower_test(&while_stmt.test);
                let label = if self.dynamic_values {
                    self.take_loop_label()
                } else {
                    String::new()
                };
                let body = if self.dynamic_values {
                    self.lower_loop_body(&while_stmt.body, &label.clone(), &label.clone())
                } else {
                    self.lower_stmt(&while_stmt.body)
                };
                let prefix = if label.is_empty() {
                    label
                } else {
                    format!("'{label}: ")
                };
                format!(
                    "{}{prefix}while {} {{\n{}\n{}}}",
                    self.pad(),
                    test,
                    body,
                    self.pad()
                )
            }
            // PLACEHOLDER_REMAINING_STMTS
            Stmt::Try(try_stmt) => self.lower_try(try_stmt),
            Stmt::Throw(throw_stmt) => {
                let arg = self.lower_expr(&throw_stmt.arg);
                if self.dynamic_values {
                    // Thrown JS values travel as panic payloads via the shared
                    // `PanicValue` wrapper (Value is not Send); catch_unwind in
                    // compiled try/catch and in the promise reaction runner
                    // both recover it.
                    format!("{}w3cos_core::throw_value({});", self.pad(), arg)
                } else {
                    format!("{}panic!(\"{{}}\", {});", self.pad(), arg)
                }
            }
            Stmt::Switch(switch) => self.lower_switch(switch),
            Stmt::Break(break_stmt) => {
                if !self.dynamic_values {
                    return format!("{}break;", self.pad());
                }
                match &break_stmt.label {
                    Some(label) => {
                        let js = atom_str(&label.sym);
                        let rust = self
                            .named_labels
                            .iter()
                            .rev()
                            .find(|(name, _)| name == &js)
                            .map(|(_, rust)| rust.clone());
                        match rust {
                            Some(rust) => format!("{}break '{rust};", self.pad()),
                            None if !self.try_flow_stack.is_empty() => format!(
                                "{}return {}::Break({js:?});",
                                self.pad(),
                                self.try_flow_stack.last().expect("checked above")
                            ),
                            None => format!("{}break; /* unresolved label {js} */", self.pad()),
                        }
                    }
                    None => match self.break_labels.last() {
                        Some(rust) => format!("{}break '{rust};", self.pad()),
                        None if !self.try_flow_stack.is_empty() => format!(
                            "{}return {}::Break(\"\");",
                            self.pad(),
                            self.try_flow_stack.last().expect("checked above")
                        ),
                        None => format!("{}break;", self.pad()),
                    },
                }
            }
            Stmt::Continue(continue_stmt) => {
                if !self.dynamic_values {
                    return format!("{}continue;", self.pad());
                }
                match &continue_stmt.label {
                    Some(label) => {
                        let js = atom_str(&label.sym);
                        let rust = self
                            .named_loop_labels
                            .iter()
                            .rev()
                            .find(|(name, _)| name == &js)
                            .map(|(_, rust)| rust.clone());
                        match rust {
                            Some(rust) => format!("{}continue '{rust};", self.pad()),
                            None if !self.try_flow_stack.is_empty() => format!(
                                "{}return {}::Continue({js:?});",
                                self.pad(),
                                self.try_flow_stack.last().expect("checked above")
                            ),
                            None => {
                                format!("{}continue; /* unresolved label {js} */", self.pad())
                            }
                        }
                    }
                    None => match self.loop_labels.last() {
                        Some(rust) => format!("{}continue '{rust};", self.pad()),
                        None if !self.try_flow_stack.is_empty() => format!(
                            "{}return {}::Continue(\"\");",
                            self.pad(),
                            self.try_flow_stack.last().expect("checked above")
                        ),
                        None => format!("{}continue;", self.pad()),
                    },
                }
            }
            Stmt::DoWhile(do_while) => {
                let label = if self.dynamic_values {
                    self.take_loop_label()
                } else {
                    String::new()
                };
                self.indent += 4;
                let body = if self.dynamic_values {
                    self.lower_loop_body(&do_while.body, &label.clone(), &label.clone())
                } else {
                    self.lower_stmt(&do_while.body)
                };
                self.indent -= 4;
                let test = self.lower_test(&do_while.test);
                let (prefix, break_) = if label.is_empty() {
                    (String::new(), "break;".to_string())
                } else {
                    (format!("'{label}: "), format!("break '{label};"))
                };
                if self.dynamic_values {
                    // `continue` in a do-while must run the test: the test
                    // lives at the loop head, guarded so the first iteration
                    // always runs the body (JS do-while semantics).
                    let inner_pad = " ".repeat(self.indent + 4);
                    format!(
                        "{}let mut __w3cos_first = true;\n{}{prefix}loop {{\n{inner_pad}if !__w3cos_first {{ if !({test}) {{ {break_} }} }}\n{inner_pad}__w3cos_first = false;\n{}\n{}}}",
                        self.pad(),
                        self.pad(),
                        body,
                        self.pad()
                    )
                } else {
                    format!(
                        "{}{prefix}loop {{\n{}\n{}if !({}) {{ {} }}\n{}}}",
                        self.pad(),
                        body,
                        " ".repeat(self.indent + 4),
                        test,
                        break_,
                        self.pad()
                    )
                }
            }
            Stmt::ForIn(for_in) => {
                let right = self.lower_expr(&for_in.right);
                let label = if self.dynamic_values {
                    self.take_loop_label()
                } else {
                    String::new()
                };
                let (left, prelude) = self.lower_for_head(&for_in.left);
                // Register the loop variable(s) so the body (and closures
                // capturing them) can reference them.
                let saved_known = self.known_values.clone();
                match &for_in.left {
                    ForHead::VarDecl(vd) => {
                        if let Some(d) = vd.decls.first() {
                            collect_pattern_names(&d.name, &mut self.known_values);
                        }
                    }
                    ForHead::Pat(p) => collect_pattern_names(p, &mut self.known_values),
                    _ => {}
                }
                self.indent += 4;
                let body = if self.dynamic_values {
                    self.lower_loop_body(&for_in.body, &label.clone(), &label.clone())
                } else {
                    self.lower_stmt(&for_in.body)
                };
                self.indent -= 4;
                self.known_values = saved_known;
                let body = if prelude.is_empty() {
                    body
                } else {
                    format!("{prelude}\n{body}")
                };
                let prefix = if label.is_empty() {
                    label
                } else {
                    format!("'{label}: ")
                };
                format!(
                    "{}{prefix}for {left} in w3cos_core::intrinsics::for_in_keys(&{right}).iter() {{\n{}\n{}}}",
                    self.pad(),
                    body,
                    self.pad()
                )
            }
            Stmt::ForOf(for_of) => {
                let right = self.lower_expr(&for_of.right);
                let label = if self.dynamic_values {
                    self.take_loop_label()
                } else {
                    String::new()
                };
                let (left, prelude) = self.lower_for_head(&for_of.left);
                let saved_known = self.known_values.clone();
                match &for_of.left {
                    ForHead::VarDecl(vd) => {
                        if let Some(d) = vd.decls.first() {
                            collect_pattern_names(&d.name, &mut self.known_values);
                        }
                    }
                    ForHead::Pat(p) => collect_pattern_names(p, &mut self.known_values),
                    _ => {}
                }
                self.indent += 4;
                let body = if self.dynamic_values {
                    self.lower_loop_body(&for_of.body, &label.clone(), &label.clone())
                } else {
                    self.lower_stmt(&for_of.body)
                };
                self.indent -= 4;
                self.known_values = saved_known;
                let body = if prelude.is_empty() {
                    body
                } else {
                    format!("{prelude}\n{body}")
                };
                let prefix = if label.is_empty() {
                    label
                } else {
                    format!("'{label}: ")
                };
                format!(
                    "{}{prefix}for {left} in {right}.iter() {{\n{}\n{}}}",
                    self.pad(),
                    body,
                    self.pad()
                )
            }
            Stmt::Labeled(labeled) => {
                let label = atom_str(&labeled.label.sym);
                if !self.dynamic_values {
                    let body = self.lower_stmt(&labeled.body);
                    return format!("{}// label: {label}\n{body}", self.pad());
                }
                let rust = format!("__js_{label}");
                match labeled.body.as_ref() {
                    // Labeled loop: attach the label to the loop itself so
                    // `break lbl` / `continue lbl` both work.
                    Stmt::For(_)
                    | Stmt::ForIn(_)
                    | Stmt::ForOf(_)
                    | Stmt::While(_)
                    | Stmt::DoWhile(_) => {
                        self.named_labels.push((label.clone(), rust.clone()));
                        self.named_loop_labels.push((label.clone(), rust.clone()));
                        self.pending_loop_label = Some(rust);
                        let out = self.lower_stmt(&labeled.body);
                        self.named_loop_labels.pop();
                        self.named_labels.pop();
                        out
                    }
                    // Labeled block (or any other statement): wrap in a Rust
                    // labeled block so `break lbl` targets it.
                    _ => {
                        self.named_labels.push((label, rust.clone()));
                        self.break_labels.push(rust.clone());
                        let body = self.lower_stmt(&labeled.body);
                        self.break_labels.pop();
                        self.named_labels.pop();
                        format!("{}'{rust}: {{\n{}\n{}}}", self.pad(), body, self.pad())
                    }
                }
            }
            Stmt::Empty(_) => String::new(),
            _ => format!("{}/* unsupported stmt */", self.pad()),
        }
    }

    fn lower_decl(&mut self, decl: &Decl) -> String {
        match decl {
            Decl::Var(var_decl) => {
                let mut lines = Vec::new();
                for d in &var_decl.decls {
                    let val = d
                        .init
                        .as_ref()
                        .map(|e| self.lower_expr(e))
                        .unwrap_or_else(|| {
                            if self.dynamic_values {
                                "w3cos_core::Value::Undefined".to_string()
                            } else {
                                "Default::default()".to_string()
                            }
                        });
                    if self.dynamic_values && !matches!(d.name, Pat::Ident(_)) {
                        let temporary = format!("__binding{}", self.temp_index);
                        self.temp_index += 1;
                        lines.push(format!("{}let {temporary} = {val};", self.pad()));
                        self.lower_dynamic_local_pattern(
                            &d.name,
                            &temporary,
                            &mut lines,
                            self.indent,
                        );
                        collect_pattern_names(&d.name, &mut self.known_values);
                        continue;
                    }
                    let name = self.lower_pat(&d.name);
                    if self.dynamic_values
                        && matches!(&d.name, Pat::Ident(_))
                        && self.hoisted_vars.contains(&name)
                    {
                        // Hoisted binding: assign into the slot pre-declared
                        // at the fn body's top (see hoist_fn_body_vars).
                        if self.is_boxed(&name) {
                            lines.push(format!("{}{}", self.pad(), Self::boxed_write(&name, &val)));
                        } else {
                            lines.push(format!("{}{name} = {val};", self.pad()));
                        }
                        continue;
                    }
                    let binding = if self.dynamic_values {
                        // JS bindings are all reassignable → `let mut`; boxed
                        // (captured+assigned) ones get the shared cell.
                        self.bind_local(&name, &val)
                    } else {
                        let kw = if var_decl.kind == VarDeclKind::Const {
                            "let"
                        } else {
                            "let mut"
                        };
                        format!("{kw} {name} = {val};")
                    };
                    lines.push(format!("{}{binding}", self.pad()));
                    collect_pattern_names(&d.name, &mut self.known_values);
                }
                lines.join("\n")
            }
            Decl::Fn(fn_decl) => {
                let name = binding_rust_ident(&fn_decl.ident.sym.to_string());
                let body_stmts: &[Stmt] = fn_decl
                    .function
                    .body
                    .as_ref()
                    .map(|b| b.stmts.as_slice())
                    .unwrap_or_default();
                if self.dynamic_values {
                    let self_refs = stmts_reference_ident(body_stmts, &name);
                    let pats: Vec<Pat> = fn_decl
                        .function
                        .params
                        .iter()
                        .map(|p| p.pat.clone())
                        .collect();
                    let param_names = pattern_names(&pats);
                    let outer_candidates: HashSet<String> = self
                        .known_values
                        .difference(&param_names)
                        .cloned()
                        .collect();
                    let needs_capture = stmts_reference_any_ident(body_stmts, &outer_candidates);
                    if !self_refs {
                        // Nested fn declaration → a closure value so it can
                        // capture enclosing locals (Rust fn items cannot).
                        let value = self.lower_dynamic_function_value(&pats, body_stmts);
                        if self.hoisted_vars.contains(&name) {
                            // Fn declarations hoist: assign the hoisted slot.
                            if self.is_boxed(&name) {
                                return format!(
                                    "{}{}",
                                    self.pad(),
                                    Self::boxed_write(&name, &value)
                                );
                            }
                            return format!("{}{name} = {value};", self.pad());
                        }
                        self.known_values.insert(name.clone());
                        return format!("{}{}", self.pad(), self.bind_local(&name, &value));
                    }
                    if needs_capture || stmts_reference_ident(body_stmts, "arguments") {
                        // Self-recursive AND capturing: the binding is
                        // pre-declared (hoisted) so the closure can capture
                        // it; the recursive reference sees the value captured
                        // at creation time (the pre-declared Undefined), so
                        // recursion degrades — recorded limitation.
                        // (`arguments` also forces the closure form: fn items
                        // have no `__args` in scope.)
                        self.known_values.insert(name.clone());
                        let value = self.lower_dynamic_function_value(&pats, body_stmts);
                        if self.hoisted_vars.contains(&name) {
                            if self.is_boxed(&name) {
                                return format!(
                                    "{}{}",
                                    self.pad(),
                                    Self::boxed_write(&name, &value)
                                );
                            }
                            return format!("{}{name} = {value};", self.pad());
                        }
                        if self.is_boxed(&name) {
                            // Boxed (captured+assigned): the cell is shared
                            // with the closure, so recursion stays live.
                            return format!(
                                "{}let {name} = std::rc::Rc::new(std::cell::RefCell::new(w3cos_core::Value::Undefined));\n{}{}",
                                self.pad(),
                                self.pad(),
                                Self::boxed_write(&name, &value)
                            );
                        }
                        return format!(
                            "{}let mut {name} = w3cos_core::Value::Undefined;\n{}{name} = {value};",
                            self.pad(),
                            self.pad()
                        );
                    }
                    // Self-recursive but capture-free: keep the fn-item form
                    // below (its name is in scope there).
                    // Register the name BEFORE lowering the body — recursive
                    // calls inside must already resolve to the direct
                    // fn-item call form `name(vec![...])`.
                    self.fn_item_names.insert(name.clone());
                }
                let params = fn_decl
                    .function
                    .params
                    .iter()
                    .map(|p| {
                        let name = self.lower_pat(&p.pat);
                        if self.dynamic_values {
                            format!("{name}: w3cos_core::Value")
                        } else {
                            name
                        }
                    })
                    .collect::<Vec<_>>()
                    .join(", ");
                // A nested fn has its own return type; try-flow wrapping from
                // an enclosing try block must not leak into its body.
                let saved_flow = std::mem::take(&mut self.try_flow_stack);
                // Bind the params for the body (and restore afterwards so
                // they don't leak into the enclosing scope).
                let saved_known = self.known_values.clone();
                // break/continue labels do not cross the fn boundary.
                let saved_loop_labels = std::mem::take(&mut self.loop_labels);
                let saved_break_labels = std::mem::take(&mut self.break_labels);
                let saved_named_labels = std::mem::take(&mut self.named_labels);
                let saved_named_loop_labels = std::mem::take(&mut self.named_loop_labels);
                let pats: Vec<Pat> = fn_decl
                    .function
                    .params
                    .iter()
                    .map(|p| p.pat.clone())
                    .collect();
                self.bind_patterns(&pats);
                let saved_boxed = self.enter_fn_scope(&pats, body_stmts);
                // Param bindings are part of the fn scope: they must see the
                // same boxed set as the body (a param captured by a nested
                // closure and assigned is emitted as a cell).
                let bindings = if self.dynamic_values {
                    Some(self.lower_closure_params(&pats))
                } else {
                    None
                };
                let body = fn_decl
                    .function
                    .body
                    .as_ref()
                    .map(|b| {
                        let prologue = self.hoist_fn_body_vars(&b.stmts);
                        format!("{prologue}{}", self.lower_stmts(&b.stmts))
                    })
                    .unwrap_or_default();
                self.try_flow_stack = saved_flow;
                self.known_values = saved_known;
                self.loop_labels = saved_loop_labels;
                self.break_labels = saved_break_labels;
                self.named_labels = saved_named_labels;
                self.named_loop_labels = saved_named_loop_labels;
                self.leave_fn_scope(saved_boxed);
                if self.dynamic_values {
                    // Nested fn items use the bundle-wide `(__args)` calling
                    // convention so they can be wrapped as Values and called
                    // uniformly (see fn_item_names).
                    self.fn_item_names.insert(name.clone());
                    let bindings = bindings.unwrap_or_default();
                    format!(
                        "{}fn {name}(__args: Vec<w3cos_core::Value>) -> w3cos_core::Value {{\n{}  {bindings}{body}\n{}w3cos_core::Value::Undefined\n{}}}",
                        self.pad(),
                        " ".repeat(self.indent + 4),
                        " ".repeat(self.indent + 4),
                        self.pad()
                    )
                } else {
                    format!(
                        "{}fn {name}({params}) {{\n{body}\n{}}}",
                        self.pad(),
                        self.pad()
                    )
                }
            }
            Decl::Class(class_decl) => {
                if self.dynamic_values {
                    // Nested class declaration → local binding holding the
                    // eagerly-built class value.
                    let name = binding_rust_ident(&class_decl.ident.sym.to_string());
                    self.known_values.insert(name.clone());
                    let class_expr = ClassExpr {
                        ident: Some(class_decl.ident.clone()),
                        class: class_decl.class.clone(),
                    };
                    let value = self.lower_class_value(&class_expr);
                    if self.hoisted_vars.contains(&name) {
                        // Hoisted class: assign the pre-declared slot so
                        // forward references and method self-references see
                        // the live binding (boxed when captured).
                        if self.is_boxed(&name) {
                            return format!("{}{}", self.pad(), Self::boxed_write(&name, &value));
                        }
                        return format!("{}{name} = {value};", self.pad());
                    }
                    format!("{}{}", self.pad(), self.bind_local(&name, &value))
                } else {
                    format!("{}/* unsupported decl */", self.pad())
                }
            }
            _ => format!("{}/* unsupported decl */", self.pad()),
        }
    }

    /// The `for`-loop pattern plus a destructuring prelude for a
    /// for-in/for-of head: plain idents bind directly in the loop pattern;
    /// destructuring heads bind `__item` and destructure inside the body.
    /// Dynamic mode handles JS scoping faithfully: `var` heads write through
    /// to the hoisted fn-scope slot, `let`/`const` heads get a fresh
    /// per-iteration binding (boxed as a cell when captured+assigned), and
    /// declaration-free heads write through to the existing binding.
    fn lower_for_head(&self, head: &ForHead) -> (String, String) {
        let pat = match head {
            ForHead::VarDecl(vd) => vd.decls.first().map(|d| &d.name),
            ForHead::Pat(p) => Some(p.as_ref()),
            _ => None,
        };
        if !self.dynamic_values {
            return match pat {
                Some(Pat::Ident(_)) | None => {
                    let name = pat
                        .map(|p| self.lower_pat(p))
                        .unwrap_or_else(|| "_".to_string());
                    (name, String::new())
                }
                Some(p) => {
                    let mut lines = Vec::new();
                    self.lower_dynamic_local_pattern(p, "__item", &mut lines, self.indent + 4);
                    ("__item".to_string(), lines.join("\n"))
                }
            };
        }
        let pad = " ".repeat(self.indent + 4);
        match head {
            ForHead::VarDecl(vd) => {
                let Some(declarator) = vd.decls.first() else {
                    return ("_".to_string(), String::new());
                };
                match &declarator.name {
                    Pat::Ident(ident) => {
                        let name = binding_rust_ident(&ident.id.sym.to_string());
                        let fn_scoped =
                            vd.kind == VarDeclKind::Var || self.hoisted_vars.contains(&name);
                        if fn_scoped {
                            // `var` loop heads share one fn-scope binding:
                            // write through to the hoisted slot.
                            let write = if self.is_boxed(&name) {
                                Self::boxed_write(&name, "__it")
                            } else {
                                format!("{name} = __it;")
                            };
                            ("__it".to_string(), format!("{pad}{write}"))
                        } else if self.is_boxed(&name) {
                            // Captured+assigned loop variable: per-iteration
                            // cell shared with closures created in the body.
                            (
                                "__it".to_string(),
                                format!(
                                    "{pad}let {name} = std::rc::Rc::new(std::cell::RefCell::new(__it));"
                                ),
                            )
                        } else {
                            // Fresh per-iteration binding; `mut` because JS
                            // loop variables are reassignable in the body.
                            (format!("mut {name}"), String::new())
                        }
                    }
                    pattern => {
                        let mut lines = Vec::new();
                        self.lower_dynamic_local_pattern(
                            pattern,
                            "__item",
                            &mut lines,
                            self.indent + 4,
                        );
                        ("__item".to_string(), lines.join("\n"))
                    }
                }
            }
            ForHead::Pat(p) => match p.as_ref() {
                Pat::Ident(ident) => {
                    let name = binding_rust_ident(&ident.id.sym.to_string());
                    let write = if self.is_boxed(&name) {
                        Self::boxed_write(&name, "__it")
                    } else {
                        format!("{name} = __it;")
                    };
                    ("__it".to_string(), format!("{pad}{write}"))
                }
                pattern => {
                    let mut lines = Vec::new();
                    self.lower_dynamic_assign_pattern(pattern, "__item", &mut lines);
                    let prelude = lines
                        .iter()
                        .map(|line| format!("{pad}{line}"))
                        .collect::<Vec<_>>()
                        .join("\n");
                    ("__item".to_string(), prelude)
                }
            },
            _ => ("_".to_string(), String::new()),
        }
    }

    /// Lower an expression whose only use is its truthiness (an `if`,
    /// `while`, `do`/`while` or `for` test, or a ternary test). In dynamic
    /// mode this yields a Rust `bool` expression; in static mode it is the
    /// plain lowered expression (already a Rust `bool`).
    fn lower_test(&self, expr: &Expr) -> String {
        if self.dynamic_values {
            self.lower_truthy(expr)
        } else {
            self.lower_expr(expr)
        }
    }

    /// ECMAScript `ToBoolean(expr)` as a native Rust `bool` (dynamic mode).
    ///
    /// Logical operators in a truthiness-only position never need the value
    /// of the operand they select, so `a && b` becomes
    /// `a.to_bool() && b.to_bool()`: Rust's own short-circuit keeps JS
    /// evaluation order and skips building/moving the selected `Value`
    /// (and the second `to_bool` the old `{ let __l = a; ... }.to_bool()`
    /// shape paid). The result is always safe as an operand of `&&`, `||`
    /// and `!` (compound forms are parenthesized).
    fn lower_truthy(&self, expr: &Expr) -> String {
        match expr {
            Expr::Paren(paren) => self.lower_truthy(&paren.expr),
            Expr::Lit(Lit::Bool(b)) => b.value.to_string(),
            Expr::Bin(bin) if bin.op == BinaryOp::LogicalAnd || bin.op == BinaryOp::LogicalOr => {
                let left = self.lower_truthy(&bin.left);
                let right = self.lower_truthy(&bin.right);
                let op = if bin.op == BinaryOp::LogicalAnd {
                    "&&"
                } else {
                    "||"
                };
                format!("({left} {op} {right})")
            }
            Expr::Bin(bin) if bin.op == BinaryOp::NullishCoalescing => {
                // The nullish test needs the left Value itself; only the
                // final truthiness is a bool.
                let left = self.lower_expr(&bin.left);
                let right = self.lower_truthy(&bin.right);
                format!(
                    "{{ let __l = {left}; if __l.is_nullish() {{ {right} }} else {{ __l.to_bool() }} }}"
                )
            }
            Expr::Unary(unary) if unary.op == UnaryOp::Bang => {
                let arg = self.lower_truthy(&unary.arg);
                format!("(!{arg})")
            }
            _ => {
                let value = self.lower_expr(expr);
                format!("({value}).to_bool()")
            }
        }
    }

    fn lower_if(&mut self, if_stmt: &IfStmt) -> String {
        let test = self.lower_test(&if_stmt.test);
        self.indent += 4;
        let cons = self.lower_stmt(&if_stmt.cons);
        self.indent -= 4;
        let mut out = format!("{}if {} {{\n{}\n{}}}", self.pad(), test, cons, self.pad());
        if let Some(alt) = &if_stmt.alt {
            self.indent += 4;
            let alt_code = self.lower_stmt(alt);
            self.indent -= 4;
            out.push_str(&format!(" else {{\n{}\n{}}}", alt_code, self.pad()));
        }
        out
    }

    fn lower_for(&mut self, for_stmt: &ForStmt) -> String {
        let init = for_stmt
            .init
            .as_ref()
            .map(|v| match v {
                VarDeclOrExpr::VarDecl(vd) => {
                    let d = Decl::Var(vd.clone());
                    self.lower_decl(&d).trim().to_string()
                }
                VarDeclOrExpr::Expr(e) => format!("{};", self.lower_expr(e)),
            })
            .unwrap_or_default();
        let test = for_stmt
            .test
            .as_ref()
            .map(|e| self.lower_test(e))
            .unwrap_or_else(|| "true".to_string());
        let update = for_stmt
            .update
            .as_ref()
            .map(|e| self.lower_expr(e))
            .unwrap_or_default();
        let label = if self.dynamic_values {
            self.take_loop_label()
        } else {
            String::new()
        };
        self.indent += 4;
        let body = if self.dynamic_values {
            self.lower_loop_body(&for_stmt.body, &label.clone(), &label.clone())
        } else {
            self.lower_stmt(&for_stmt.body)
        };
        self.indent -= 4;

        let inner_pad = " ".repeat(self.indent + 4);
        let mut out = String::new();
        // Emit init before the loop
        if !init.is_empty() {
            out.push_str(&format!("{}{}\n", self.pad(), init));
        }
        let (prefix, break_) = if label.is_empty() {
            (String::new(), "break;".to_string())
        } else {
            (format!("'{label}: "), format!("break '{label};"))
        };
        // JS `continue` must run the update before re-testing. Rust
        // `continue` jumps to the loop head, so the update lives at the head
        // guarded by a first-iteration flag (emitted only when there IS an
        // update; otherwise plain `continue` is already correct).
        let first_flag = self.dynamic_values && !update.is_empty();
        if first_flag {
            out.push_str(&format!("{}let mut __w3cos_first = true;\n", self.pad()));
        }
        out.push_str(&format!("{}{prefix}loop {{\n", self.pad()));
        if first_flag {
            out.push_str(&format!(
                "{inner_pad}if !__w3cos_first {{ {update}; }}\n{inner_pad}__w3cos_first = false;\n"
            ));
        }
        // Emit break condition
        if test != "true" {
            out.push_str(&format!("{inner_pad}if !({test}) {{ {break_} }}\n"));
        }
        out.push_str(&body);
        out.push('\n');
        // Emit update at the tail when there is no continue-flag to run it.
        if !first_flag && !update.is_empty() {
            out.push_str(&format!("{inner_pad}{update};\n"));
        }
        out.push_str(&format!("{}}}", self.pad()));
        out
    }

    fn lower_try(&mut self, try_stmt: &TryStmt) -> String {
        if !self.dynamic_values {
            return self.lower_try_static(try_stmt);
        }
        // JS try/catch/finally on top of panic unwinding:
        //
        // ```text
        // enum __FlowN { Done, Return(Value), Break(&str), Continue(&str), Throw(...) }
        // let __flowN = (|| -> __FlowN {
        //     match catch_unwind(|| { <try body>; __FlowN::Done }) {
        //         Ok(flow) => flow,
        //         Err(payload) => { bind catch param; catch body as flow }
        //     }
        // })();
        // <finally body>                        // always runs
        // match __flowN { Done => {}, Return(v) => propagate, Throw(p) => resume_unwind(p) }
        // ```
        //
        // `return` inside try/catch lowers to `return __FlowN::Return(v)` from
        // the flow closure (see Stmt::Return), so finally runs on every path;
        // the epilogue then propagates the early return (or re-throws, which
        // an enclosing try catches as its own payload — nested try works).
        let index = self.temp_index;
        self.temp_index += 1;
        let flow = format!("__Flow{index}");
        let pad0 = self.pad();
        let pad1 = " ".repeat(self.indent + 4);
        let pad2 = " ".repeat(self.indent + 8);
        let pad3 = " ".repeat(self.indent + 12);
        let pad4 = " ".repeat(self.indent + 16);
        let outer_break_label = self.break_labels.last().cloned();
        let outer_continue_label = self.loop_labels.last().cloned();
        let outer_named_labels = self.named_labels.clone();
        let outer_named_loop_labels = self.named_loop_labels.clone();

        let mut out = String::new();
        if try_has_await(try_stmt) {
            // AssertUnwindSafe across .await is unsound (a future may be held
            // across the unwind boundary); sync try/catch is sound.
            out.push_str(&format!(
                "{pad0}// compile_warning: try/catch around `await` is best-effort only\n"
            ));
        }
        out.push_str(&format!(
            "{pad0}{{\n{pad1}enum {flow} {{ Done, Return(w3cos_core::Value), Break(&'static str), Continue(&'static str), Throw(std::boxed::Box<dyn std::any::Any + Send>) }}\n{pad1}let __flow{index}: {flow} = (|| -> {flow} {{\n{pad2}let __caught{index} = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| -> {flow} {{\n"
        ));

        self.try_flow_stack.push(flow.clone());
        self.indent += 12;
        // The try body runs inside the flow closure: break/continue labels
        // from enclosing loops do not cross the closure boundary.
        let saved_loop_labels = std::mem::take(&mut self.loop_labels);
        let saved_break_labels = std::mem::take(&mut self.break_labels);
        let saved_named_labels = std::mem::take(&mut self.named_labels);
        let saved_named_loop_labels = std::mem::take(&mut self.named_loop_labels);
        let try_body = self.lower_stmts(&try_stmt.block.stmts);
        self.loop_labels = saved_loop_labels;
        self.break_labels = saved_break_labels;
        self.named_labels = saved_named_labels;
        self.named_loop_labels = saved_named_loop_labels;
        self.indent -= 12;
        out.push_str(&try_body);
        out.push_str(&format!(
            "\n{pad3}{flow}::Done\n{pad2}}}));\n{pad2}match __caught{index} {{\n{pad3}Ok(flow) => flow,\n{pad3}Err(__payload{index}) => {{\n"
        ));

        if let Some(handler) = &try_stmt.handler {
            // Mirror w3cos_core's payload_to_value: JS exceptions thrown by
            // compiled code or builtins arrive as PanicValue; native Rust
            // panics degrade to a string value.
            let payload_value = format!(
                "{{ if let Some(__v) = __payload{index}.downcast_ref::<w3cos_core::Value>() {{ __v.clone() }} else if let Some(__w) = __payload{index}.downcast_ref::<w3cos_core::PanicValue>() {{ __w.0.clone() }} else if let Some(__s) = __payload{index}.downcast_ref::<&'static str>() {{ w3cos_core::Value::from(*__s) }} else if let Some(__s) = __payload{index}.downcast_ref::<String>() {{ w3cos_core::Value::from(__s.clone()) }} else {{ w3cos_core::Value::from(\"native panic\") }} }}"
            );
            let saved_known = self.known_values.clone();
            match &handler.param {
                Some(Pat::Ident(ident)) => {
                    let name = binding_rust_ident(&ident.id.sym.to_string());
                    out.push_str(&format!(
                        "{pad4}{}\n",
                        self.bind_local(&name, &payload_value)
                    ));
                    self.known_values.insert(name);
                }
                Some(pattern) => {
                    let err = format!("__err{index}");
                    out.push_str(&format!("{pad4}let {err} = {payload_value};\n"));
                    let mut lines = Vec::new();
                    self.lower_dynamic_local_pattern(pattern, &err, &mut lines, self.indent + 16);
                    for line in lines {
                        out.push_str(&line);
                        out.push('\n');
                    }
                    collect_pattern_names(pattern, &mut self.known_values);
                }
                None => {}
            }
            out.push_str(&format!(
                "{pad4}let __caught2{index} = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| -> {flow} {{\n"
            ));
            self.indent += 20;
            // The catch body also runs inside a flow closure.
            let saved_loop_labels = std::mem::take(&mut self.loop_labels);
            let saved_break_labels = std::mem::take(&mut self.break_labels);
            let saved_named_labels = std::mem::take(&mut self.named_labels);
            let saved_named_loop_labels = std::mem::take(&mut self.named_loop_labels);
            let catch_body = self.lower_stmts(&handler.body.stmts);
            self.loop_labels = saved_loop_labels;
            self.break_labels = saved_break_labels;
            self.named_labels = saved_named_labels;
            self.named_loop_labels = saved_named_loop_labels;
            self.indent -= 20;
            self.known_values = saved_known;
            out.push_str(&catch_body);
            out.push_str(&format!(
                "\n{}__Flow{}::Done\n{pad4}}}));\n{pad4}match __caught2{index} {{\n{}Ok(flow) => flow,\n{}Err(__rethrown{index}) => {flow}::Throw(__rethrown{index}),\n{pad4}}}\n",
                " ".repeat(self.indent + 20),
                index,
                " ".repeat(self.indent + 20),
                " ".repeat(self.indent + 20),
            ));
        } else {
            // No catch: finally runs, then the panic resumes.
            out.push_str(&format!("{pad4}{flow}::Throw(__payload{index})\n"));
        }
        out.push_str(&format!("{pad3}}}\n{pad2}}}\n{pad1}}})();\n"));
        self.try_flow_stack.pop();

        // Finally runs on every path (its own `return`/throw wins naturally:
        // it is emitted outside the flow closure).
        if let Some(finalizer) = &try_stmt.finalizer {
            self.indent += 4;
            let finally_body = self.lower_stmts(&finalizer.stmts);
            self.indent -= 4;
            out.push_str(&finally_body);
            out.push('\n');
        }

        let propagate = match self.try_flow_stack.last() {
            Some(outer) => format!("return {outer}::Return(v);"),
            None => "return v;".to_string(),
        };
        let propagate_break = match self.try_flow_stack.last() {
            Some(outer) => lower_flow_control_target_or(
                "break",
                outer_break_label.as_deref(),
                &outer_named_labels,
                &format!("return {outer}::Break(label);"),
            ),
            None => lower_flow_control_target(
                "break",
                outer_break_label.as_deref(),
                &outer_named_labels,
            ),
        };
        let propagate_continue = match self.try_flow_stack.last() {
            Some(outer) => lower_flow_control_target_or(
                "continue",
                outer_continue_label.as_deref(),
                &outer_named_loop_labels,
                &format!("return {outer}::Continue(label);"),
            ),
            None => lower_flow_control_target(
                "continue",
                outer_continue_label.as_deref(),
                &outer_named_loop_labels,
            ),
        };
        out.push_str(&format!(
            "{pad1}match __flow{index} {{\n{pad2}{flow}::Done => {{}}\n{pad2}{flow}::Return(v) => {{ {propagate} }}\n{pad2}{flow}::Break(label) => {{ {propagate_break} }}\n{pad2}{flow}::Continue(label) => {{ {propagate_continue} }}\n{pad2}{flow}::Throw(p) => {{ std::panic::resume_unwind(p); }}\n{pad1}}}\n{pad0}}}"
        ));
        out
    }

    /// Static (non-dynamic-Value) fallback: try/catch has no Rust equivalent
    /// in that mode; emit the bodies inline with markers.
    fn lower_try_static(&mut self, try_stmt: &TryStmt) -> String {
        self.indent += 4;
        let try_body = self.lower_stmts(&try_stmt.block.stmts);
        self.indent -= 4;
        let mut out = format!(
            "{}// try\n{}{{\n{}\n{}}}",
            self.pad(),
            self.pad(),
            try_body,
            self.pad()
        );
        if let Some(handler) = &try_stmt.handler {
            let param = handler
                .param
                .as_ref()
                .map(|p| self.lower_pat(p))
                .unwrap_or_else(|| "_e".to_string());
            self.indent += 4;
            let catch_body = self.lower_stmts(&handler.body.stmts);
            self.indent -= 4;
            out.push_str(&format!(
                "\n{}// catch ({param})\n{}{{\n{}\n{}}}",
                self.pad(),
                self.pad(),
                catch_body,
                self.pad()
            ));
        }
        if let Some(finalizer) = &try_stmt.finalizer {
            self.indent += 4;
            let fin_body = self.lower_stmts(&finalizer.stmts);
            self.indent -= 4;
            out.push_str(&format!(
                "\n{}// finally\n{}{{\n{}\n{}}}",
                self.pad(),
                self.pad(),
                fin_body,
                self.pad()
            ));
        }
        out
    }

    fn lower_switch(&mut self, switch: &SwitchStmt) -> String {
        let disc = self.lower_expr(&switch.discriminant);
        if self.dynamic_values {
            let index = self.temp_index;
            self.temp_index += 1;
            let sw = format!("__sw{index}");
            let selected = format!("__case{index}");
            let pad = self.pad();
            let mut out = format!(
                "{pad}'{sw}: {{\n{pad}    let __disc = {disc};\n{pad}    let mut {selected}: i32 = -1;\n"
            );
            let default_index = switch.cases.iter().position(|case| case.test.is_none());
            for (case_index, case) in switch.cases.iter().enumerate() {
                if let Some(test) = &case.test {
                    let test = self.lower_expr(test);
                    out.push_str(&format!(
                        "{pad}    if {selected} < 0 && __disc.strict_eq(&{test}) {{ {selected} = {case_index}; }}\n"
                    ));
                }
            }
            if let Some(default_index) = default_index {
                out.push_str(&format!(
                    "{pad}    if {selected} < 0 {{ {selected} = {default_index}; }}\n"
                ));
            }
            self.indent += 4;
            // A `break` inside a case targets the switch; a `continue`
            // targets the enclosing loop (its label stays on the loop stack).
            self.break_labels.push(sw.clone());
            for (case_index, case) in switch.cases.iter().enumerate() {
                let body = self.lower_stmts(&case.cons);
                out.push_str(&format!(
                    "{}if {selected} >= 0 && {selected} <= {case_index} {{\n{body}\n{}}}\n",
                    self.pad(),
                    self.pad()
                ));
            }
            self.break_labels.pop();
            self.indent -= 4;
            out.push_str(&format!("{pad}}}"));
            return out;
        }
        let mut out = format!("{}match {} {{\n", self.pad(), disc);
        self.indent += 4;
        for case in &switch.cases {
            let pat = match &case.test {
                Some(test) => self.lower_expr(test),
                None => "_".to_string(),
            };
            let body = self.lower_stmts(&case.cons);
            out.push_str(&format!(
                "{}{} => {{\n{}\n{}}}\n",
                self.pad(),
                pat,
                body,
                self.pad()
            ));
        }
        self.indent -= 4;
        out.push_str(&format!("{}}}", self.pad()));
        out
    }

    pub fn lower_expr(&self, expr: &Expr) -> String {
        match expr {
            Expr::Ident(ident) => {
                // `self` sanitizes to `self_` (Rust keyword), so the globals
                // table in resolve_value would miss it; resolve the raw name.
                if self.dynamic_values
                    && ident.sym == *"self"
                    && !self.is_name_shadowed("self")
                    && !self.is_name_shadowed("self_")
                {
                    return "w3cos_runtime::jsdom::window_value()".to_string();
                }
                self.resolve_js_value(&ident.sym.to_string())
            }
            Expr::Lit(lit) => self.lower_lit(lit),
            Expr::New(new_expr) => {
                let args = new_expr
                    .args
                    .as_ref()
                    .map(|a| {
                        a.iter()
                            .map(|arg| self.lower_argument(&arg.expr))
                            .collect::<Vec<_>>()
                            .join(", ")
                    })
                    .unwrap_or_default();
                if self.dynamic_values {
                    let callee_name = match new_expr.callee.as_ref() {
                        Expr::Ident(identifier) => Some(identifier.sym.to_string()),
                        _ => None,
                    };
                    // Keep builtin special-cases (native Rust constructors).
                    if let Some(name) = &callee_name {
                        // Map/Set/WeakMap/WeakSet are NOT special-cased: when
                        // unshadowed they resolve (below) to the
                        // w3cos_core::collections class values and go through
                        // class::construct like any other class.
                        // Unshadowed globals with dedicated core constructors.
                        // Match the JS spelling: `Array` escapes to `Array_`
                        // as a Rust binding but `new Array` is still the builtin.
                        if !self.is_name_shadowed(&binding_rust_ident(name)) {
                            match name.as_str() {
                                "Promise" => {
                                    return format!(
                                        "w3cos_core::intrinsics::promise_new(vec![{args}])"
                                    );
                                }
                                // `new Array(n)` (length) vs `new Array(a,b)`
                                // (elements) per JS semantics.
                                "Array" => {
                                    return format!(
                                        "{{ let __args: Vec<w3cos_core::Value> = vec![{args}]; if __args.len() == 1 && __args[0].is_number() {{ let n = __args[0].to_number() as usize; w3cos_core::Value::array(vec![w3cos_core::Value::Undefined; n]) }} else {{ w3cos_core::Value::array(__args) }} }}"
                                    );
                                }
                                "URL" => {
                                    return format!("w3cos_core::web::url_new(vec![{args}])");
                                }
                                "URLSearchParams" => {
                                    return format!(
                                        "w3cos_core::web::url_search_params_new(vec![{args}])"
                                    );
                                }
                                "URLPattern" => {
                                    return format!(
                                        "w3cos_core::web::url_pattern_new(vec![{args}])"
                                    );
                                }
                                "Error" | "EvalError" | "RangeError" | "ReferenceError"
                                | "SyntaxError" | "TypeError" | "URIError" | "AggregateError" => {
                                    return format!(
                                        "w3cos_core::intrinsics::construct(&w3cos_core::error_class({name:?}), vec![{args}])"
                                    );
                                }
                                _ => {}
                            }
                        }
                    }
                    // Everything else — classes (own or cross-module), class
                    // expressions, constructor functions — goes through the
                    // class runtime's construct().
                    let callee_value = match &callee_name {
                        Some(name) => self.resolve_js_value(name),
                        None => self.lower_expr(&new_expr.callee),
                    };
                    format!("w3cos_core::intrinsics::construct(&{callee_value}, vec![{args}])")
                } else {
                    let callee = match new_expr.callee.as_ref() {
                        Expr::Ident(identifier) => {
                            self.resolve_js_name(&identifier.sym.to_string())
                        }
                        expression => self.lower_expr(expression),
                    };
                    format!("{callee}::new({args})")
                }
            }
            Expr::Call(call) => self.lower_call(call),
            Expr::Member(member) => self.lower_member(member),
            Expr::Assign(assign) => {
                if self.dynamic_values
                    && let AssignTarget::Simple(SimpleAssignTarget::Member(member)) = &assign.left
                {
                    let object = self.lower_expr(&member.obj);
                    if let MemberProp::PrivateName(name) = &member.prop {
                        let brand = self.private_brand();
                        let name = atom_str(&name.name);
                        let right = self.lower_expr(&assign.right);
                        if let Some(intrinsic) = compound_assign_intrinsic(assign.op) {
                            return format!(
                                "{{ let __obj = {object}; let __brand = {brand}; let __w3cos_old = w3cos_core::intrinsics::get_private(&__obj, &__brand, &w3cos_core::Value::string({name:?})); let __w3cos_av = w3cos_core::intrinsics::{intrinsic}(&__w3cos_old, &{right}); w3cos_core::intrinsics::set_private(&__obj, &__brand, &w3cos_core::Value::string({name:?}), __w3cos_av.clone()); __w3cos_av }}"
                            );
                        }
                        return format!(
                            "{{ let __obj = {object}; let __brand = {brand}; let __w3cos_av = {right}; w3cos_core::intrinsics::set_private(&__obj, &__brand, &w3cos_core::Value::string({name:?}), __w3cos_av.clone()); __w3cos_av }}"
                        );
                    }
                    let key = match &member.prop {
                        MemberProp::Ident(ident) => {
                            format!("w3cos_core::Value::string({:?})", ident.sym.to_string())
                        }
                        MemberProp::Computed(computed) => self.lower_expr(&computed.expr),
                        MemberProp::PrivateName(_) => unreachable!(),
                    };
                    let right = self.lower_expr(&assign.right);
                    if let Some(intrinsic) = compound_assign_intrinsic(assign.op) {
                        return format!(
                            "{{ let __obj = {object}; let __key = {key}; let __old = w3cos_core::intrinsics::get_property(&__obj, &__key); let __w3cos_av = w3cos_core::intrinsics::{intrinsic}(&__old, &{right}); w3cos_core::intrinsics::set_property(&__obj, &__key, __w3cos_av.clone()); __w3cos_av }}"
                        );
                    }
                    return format!(
                        "{{ let __obj = {object}; let __key = {key}; let __w3cos_av = {right}; w3cos_core::intrinsics::set_property(&__obj, &__key, __w3cos_av.clone()); __w3cos_av }}"
                    );
                }
                if self.dynamic_values
                    && let AssignTarget::Simple(SimpleAssignTarget::Ident(identifier)) =
                        &assign.left
                {
                    let original = identifier.id.sym.to_string();
                    let local = binding_rust_ident(&original);
                    if self.value_bindings.contains(&local) && !self.known_values.contains(&local) {
                        let bundled = self
                            .renames
                            .iter()
                            .find(|(name, _)| name == &local)
                            .map(|(_, bundled)| bundled.as_str())
                            .unwrap_or(&local);
                        let right = self.lower_expr(&assign.right);
                        if let Some(intrinsic) = compound_assign_intrinsic(assign.op) {
                            return format!(
                                "{bundled}_set(w3cos_core::intrinsics::{intrinsic}(&{bundled}_get(), &{right}))"
                            );
                        }
                        return format!("{bundled}_set({right})");
                    }
                    if self.is_boxed(&local) && self.known_values.contains(&local) {
                        // Rc<RefCell> local: write through the shared cell.
                        let target = self.resolve_name(&local);
                        let right = self.lower_expr(&assign.right);
                        if let Some(intrinsic) = compound_assign_intrinsic(assign.op) {
                            return format!(
                                "{{ let __w3cos_av = w3cos_core::intrinsics::{intrinsic}(&*{target}.borrow(), &{right}); *{target}.borrow_mut() = __w3cos_av.clone(); __w3cos_av }}"
                            );
                        }
                        return format!(
                            "{{ let __w3cos_av = {right}; *{target}.borrow_mut() = __w3cos_av.clone(); __w3cos_av }}"
                        );
                    }
                    if !self.known_values.contains(&local) {
                        // Assignment to a non-local, non-cell binding: a
                        // module-level fn/class/namespace accessor (not
                        // assignable in Rust), an import (read-only), or an
                        // implicit global (sloppy-mode UMD guards). Evaluate
                        // the RHS (and the current value for compound ops)
                        // and drop the write — documented degradation that
                        // keeps emission total.
                        let right = self.lower_expr(&assign.right);
                        if let Some(intrinsic) = compound_assign_intrinsic(assign.op) {
                            let target = self.resolve_value_with(&local, &original);
                            return format!(
                                "{{ let __w3cos_av = w3cos_core::intrinsics::{intrinsic}(&{target}, &{right}); __w3cos_av }} /* write dropped: non-assignable binding */"
                            );
                        }
                        return format!(
                            "{{ let __w3cos_av = {right}; __w3cos_av }} /* write dropped: non-assignable binding */"
                        );
                    }
                    if let Some(intrinsic) = compound_assign_intrinsic(assign.op) {
                        let target = self.resolve_name(&local);
                        let right = self.lower_expr(&assign.right);
                        return format!(
                            "{{ let __w3cos_av = w3cos_core::intrinsics::{intrinsic}(&{target}, &{right}); {target} = __w3cos_av.clone(); __w3cos_av }}"
                        );
                    }
                }
                // `super.x = v` — define on the parent prototype chain is not
                // meaningful here; keep total by evaluating both sides.
                if self.dynamic_values
                    && let AssignTarget::Simple(SimpleAssignTarget::SuperProp(_)) = &assign.left
                {
                    let right = self.lower_expr(&assign.right);
                    return format!("{{ let value = {right}; value }} /* super.x = unsupported */");
                }
                let left = match &assign.left {
                    AssignTarget::Simple(simple) => match simple {
                        SimpleAssignTarget::Ident(i) => self.resolve_js_name(&i.id.sym.to_string()),
                        SimpleAssignTarget::Member(m) => self.lower_member(m),
                        _ => {
                            if self.dynamic_values {
                                let right = self.lower_expr(&assign.right);
                                return format!(
                                    "{{ let value = {right}; value }} /* unsupported assign target */"
                                );
                            }
                            "/* assign target */".to_string()
                        }
                    },
                    AssignTarget::Pat(_) => {
                        if self.dynamic_values {
                            // Destructuring reassignment (`[a, b] = arr`):
                            // evaluate the rhs once, then assign each element
                            // to its (already declared) binding.
                            let right = self.lower_expr(&assign.right);
                            let mut lines = Vec::new();
                            self.lower_dynamic_assign_target(
                                &assign.left,
                                "__assign_value",
                                &mut lines,
                            );
                            return format!(
                                "{{ let __assign_value = {right}; {} __assign_value }}",
                                lines.join(" ")
                            );
                        }
                        "/* pattern assign */".to_string()
                    }
                };
                let right = self.lower_expr(&assign.right);
                if self.dynamic_values {
                    format!(
                        "{{ let __w3cos_av = {right}; {left} = __w3cos_av.clone(); __w3cos_av }}"
                    )
                } else {
                    format!("{left} = {right}")
                }
            }
            Expr::Bin(bin) => {
                if self.dynamic_values
                    && bin.op == BinaryOp::In
                    && matches!(bin.left.as_ref(), Expr::PrivateName(_))
                {
                    let right = self.lower_expr(&bin.right);
                    let brand = self.private_brand();
                    return format!("w3cos_core::intrinsics::has_private(&{right}, &{brand})");
                }
                let left = self.lower_expr(&bin.left);
                let right = self.lower_expr(&bin.right);
                if self.dynamic_values {
                    lower_dynamic_bin_op(bin.op, &left, &right)
                } else if bin.op == BinaryOp::NullishCoalescing {
                    // Static mode represents nullable values as `Option`
                    // (`null` lowers to `None`): `a ?? b` keeps `a`'s payload
                    // and evaluates `b` only when `a` is `None`.
                    format!("({left}).unwrap_or_else(|| {right})")
                } else {
                    let op = lower_bin_op(bin.op);
                    format!("{left} {op} {right}")
                }
            }
            Expr::Unary(unary) => {
                if self.dynamic_values && unary.op == UnaryOp::TypeOf {
                    if let Expr::Ident(identifier) = unary.arg.as_ref() {
                        // Match the JS spelling. `atom_str` runs `sanitize_ident`,
                        // which now suffixes `ResizeObserver` (it is imported
                        // unqualified in every generated module).
                        match identifier.sym.to_string().as_str() {
                            "ResizeObserver" => {
                                return "w3cos_core::Value::from(\"function\")".to_string();
                            }
                            // Native W3COS is a browser host, not an SSR environment.
                            // Browser libraries select their client-side lifecycle
                            // through `typeof window !== "undefined"`.
                            "window" => {
                                return "w3cos_core::Value::from(\"object\")".to_string();
                            }
                            _ => {}
                        }
                    }
                }
                if self.dynamic_values {
                    if unary.op == UnaryOp::Delete {
                        if let Expr::Member(member) = unary.arg.as_ref() {
                            let object = self.lower_expr(&member.obj);
                            let key = match &member.prop {
                                MemberProp::Ident(ident) => format!(
                                    "w3cos_core::Value::string({:?})",
                                    ident.sym.to_string()
                                ),
                                MemberProp::Computed(computed) => self.lower_expr(&computed.expr),
                                MemberProp::PrivateName(name) => {
                                    let _ = name;
                                    return "w3cos_core::Value::Bool(false)".to_string();
                                }
                            };
                            return format!(
                                "w3cos_core::intrinsics::delete_property(&{object}, &{key})"
                            );
                        }
                        return "w3cos_core::Value::Bool(true)".to_string();
                    }
                    if unary.op == UnaryOp::Bang && is_truthiness_only_operand(&unary.arg) {
                        // `!(a && b)` / `!!x` only need the operand's
                        // truthiness: test it as a native bool instead of
                        // materializing the selected operand Value first.
                        let test = self.lower_truthy(&unary.arg);
                        return format!("w3cos_core::Value::Bool(!({test}))");
                    }
                    let arg = self.lower_expr(&unary.arg);
                    match unary.op {
                        UnaryOp::Bang => {
                            format!("w3cos_core::intrinsics::logical_not(&{arg})")
                        }
                        UnaryOp::Minus => format!("w3cos_core::intrinsics::negate(&{arg})"),
                        UnaryOp::Tilde => format!("w3cos_core::intrinsics::bitwise_not(&{arg})"),
                        UnaryOp::TypeOf => format!("w3cos_core::intrinsics::type_of(&{arg})"),
                        UnaryOp::Void => {
                            format!("{{ let _ = {arg}; w3cos_core::Value::Undefined }}")
                        }
                        _ => format!("{arg}"),
                    }
                } else {
                    let arg = self.lower_expr(&unary.arg);
                    let op = lower_unary_op(unary.op);
                    format!("{op}{arg}")
                }
            }
            Expr::Update(update) => {
                if self.dynamic_values {
                    let delta = if update.op == UpdateOp::PlusPlus {
                        "add"
                    } else {
                        "subtract"
                    };
                    if let Expr::Member(member) = update.arg.as_ref() {
                        let object = self.lower_expr(&member.obj);
                        if let MemberProp::PrivateName(name) = &member.prop {
                            let brand = self.private_brand();
                            let name = atom_str(&name.name);
                            return if update.prefix {
                                format!(
                                    "{{ let __obj = {object}; let __brand = {brand}; let __name = w3cos_core::Value::string({name:?}); let __old = w3cos_core::intrinsics::get_private(&__obj, &__brand, &__name); let __w3cos_next = w3cos_core::intrinsics::{delta}(&__old, &w3cos_core::Value::Number(1.0)); w3cos_core::intrinsics::set_private(&__obj, &__brand, &__name, __w3cos_next.clone()); __w3cos_next }}"
                                )
                            } else {
                                format!(
                                    "{{ let __obj = {object}; let __brand = {brand}; let __name = w3cos_core::Value::string({name:?}); let __w3cos_prev = w3cos_core::intrinsics::get_private(&__obj, &__brand, &__name); let __next = w3cos_core::intrinsics::{delta}(&__w3cos_prev, &w3cos_core::Value::Number(1.0)); w3cos_core::intrinsics::set_private(&__obj, &__brand, &__name, __next); __w3cos_prev }}"
                                )
                            };
                        }
                        let key = match &member.prop {
                            MemberProp::Ident(ident) => {
                                format!("w3cos_core::Value::string({:?})", ident.sym.to_string())
                            }
                            MemberProp::Computed(computed) => self.lower_expr(&computed.expr),
                            MemberProp::PrivateName(_) => unreachable!(),
                        };
                        return if update.prefix {
                            format!(
                                "{{ let __obj = {object}; let __key = {key}; let __old = w3cos_core::intrinsics::get_property(&__obj, &__key); let __w3cos_next = w3cos_core::intrinsics::{delta}(&__old, &w3cos_core::Value::Number(1.0)); w3cos_core::intrinsics::set_property(&__obj, &__key, __w3cos_next.clone()); __w3cos_next }}"
                            )
                        } else {
                            format!(
                                "{{ let __obj = {object}; let __key = {key}; let __w3cos_prev = w3cos_core::intrinsics::get_property(&__obj, &__key); let __next = w3cos_core::intrinsics::{delta}(&__w3cos_prev, &w3cos_core::Value::Number(1.0)); w3cos_core::intrinsics::set_property(&__obj, &__key, __next); __w3cos_prev }}"
                            )
                        };
                    }
                    let arg = match update.arg.as_ref() {
                        Expr::Ident(identifier) => {
                            let local = binding_rust_ident(&identifier.sym.to_string());
                            if self.value_bindings.contains(&local)
                                && !self.known_values.contains(&local)
                            {
                                // x++ on an imported/module-level variable:
                                // go through the `{bundled}_get`/`_set`
                                // accessors (can't assign to a call result).
                                let bundled = self
                                    .renames
                                    .iter()
                                    .find(|(name, _)| name == &local)
                                    .map(|(_, bundled)| bundled.as_str())
                                    .unwrap_or(&local);
                                return if update.prefix {
                                    format!(
                                        "{{ let __w3cos_next = w3cos_core::intrinsics::{delta}(&{bundled}_get(), &w3cos_core::Value::Number(1.0)); {bundled}_set(__w3cos_next.clone()); __w3cos_next }}"
                                    )
                                } else {
                                    format!(
                                        "{{ let __w3cos_prev = {bundled}_get(); {bundled}_set(w3cos_core::intrinsics::{delta}(&__w3cos_prev, &w3cos_core::Value::Number(1.0))); __w3cos_prev }}"
                                    )
                                };
                            }
                            if self.is_boxed(&local) && self.known_values.contains(&local) {
                                // Rc<RefCell> local: read/write through the cell.
                                let target = self.resolve_name(&local);
                                return if update.prefix {
                                    format!(
                                        "{{ let __w3cos_next = w3cos_core::intrinsics::{delta}(&(*{target}.borrow()).clone(), &w3cos_core::Value::Number(1.0)); *{target}.borrow_mut() = __w3cos_next.clone(); __w3cos_next }}"
                                    )
                                } else {
                                    format!(
                                        "{{ let __w3cos_prev = (*{target}.borrow()).clone(); *{target}.borrow_mut() = w3cos_core::intrinsics::{delta}(&__w3cos_prev, &w3cos_core::Value::Number(1.0)); __w3cos_prev }}"
                                    )
                                };
                            }
                            self.resolve_name(&local)
                        }
                        expression => self.lower_expr(expression),
                    };
                    return if update.prefix {
                        format!(
                            "{{ let __w3cos_next = w3cos_core::intrinsics::{delta}(&{arg}, &w3cos_core::Value::Number(1.0)); {arg} = __w3cos_next.clone(); __w3cos_next }}"
                        )
                    } else {
                        format!(
                            "{{ let __w3cos_prev = {arg}.clone(); {arg} = w3cos_core::intrinsics::{delta}(&{arg}, &w3cos_core::Value::Number(1.0)); __w3cos_prev }}"
                        )
                    };
                }
                let arg = self.lower_expr(&update.arg);
                let op = if update.op == UpdateOp::PlusPlus {
                    "+= 1"
                } else {
                    "-= 1"
                };
                if update.prefix {
                    format!("{{ {arg} {op}; {arg} }}")
                } else {
                    format!("{{ let __w3cos_prev = {arg}; {arg} {op}; __w3cos_prev }}")
                }
            }
            Expr::Paren(paren) => {
                let inner = self.lower_expr(&paren.expr);
                format!("({inner})")
            }
            Expr::Arrow(arrow) => {
                if self.dynamic_values {
                    let parameter_names = pattern_names(&arrow.params);
                    let referenced = match arrow.body.as_ref() {
                        BlockStmtOrExpr::Expr(expression) => expr_referenced_names(expression),
                        BlockStmtOrExpr::BlockStmt(block) => stmts_referenced_names(&block.stmts),
                    };
                    let mut captures =
                        capture_names(&self.known_values, &parameter_names, &referenced);
                    self.push_parent_capture(&mut captures);
                    let lower_body = |captures: &[String]| match arrow.body.as_ref() {
                        BlockStmtOrExpr::Expr(expression) => {
                            let mut ctx = self.child_dynamic_ctx();
                            ctx.known_values.extend(captures.iter().cloned());
                            ctx.bind_patterns(&arrow.params);
                            // Analyze the expression body so params captured
                            // by a nested closure and assigned get boxed.
                            let analysis_body = [Stmt::Return(ReturnStmt {
                                span: arrow.span,
                                arg: Some(expression.clone()),
                            })];
                            ctx.enter_fn_scope(&arrow.params, &analysis_body);
                            let bindings = ctx.lower_closure_params(&arrow.params);
                            (bindings, format!("return {};", ctx.lower_expr(expression)))
                        }
                        BlockStmtOrExpr::BlockStmt(block) => {
                            let mut ctx = self.child_dynamic_ctx();
                            ctx.known_values.extend(captures.iter().cloned());
                            ctx.bind_patterns(&arrow.params);
                            ctx.indent = self.indent + 4;
                            ctx.enter_fn_scope(&arrow.params, &block.stmts);
                            let bindings = ctx.lower_closure_params(&arrow.params);
                            let prologue = ctx.hoist_fn_body_vars(&block.stmts);
                            (
                                bindings,
                                format!("{prologue}{}", ctx.lower_stmts(&block.stmts)),
                            )
                        }
                    };
                    let (mut bindings, mut body) = lower_body(&captures);
                    // The AST reference walker intentionally stays lightweight and
                    // can miss identifiers nested in newer TS/JSX wrapper nodes.
                    // Reconcile against the emitted Rust, then lower once more so
                    // newly discovered captures use `.clone()` at value positions.
                    let candidates = self
                        .known_values
                        .difference(&parameter_names)
                        .cloned()
                        .collect::<Vec<_>>();
                    let lowered = format!("{bindings}{body}");
                    for capture in referenced_captures(candidates, &lowered) {
                        if !captures.contains(&capture) {
                            captures.push(capture);
                        }
                    }
                    captures.sort();
                    (bindings, body) = lower_body(&captures);
                    let capture_bindings = captures
                        .iter()
                        .map(|name| format!("let mut {name} = {name}.clone(); "))
                        .collect::<String>();
                    // Arrows capture the lexical `this` of the enclosing class
                    // member when (and only when) the body references it.
                    let this_capture = if self.this_name.is_some() && body.contains("__this") {
                        "let mut __this = __this.clone(); "
                    } else {
                        ""
                    };
                    return format!(
                        "{{ {capture_bindings}{this_capture} w3cos_core::Value::function(move |_this, __args| {{ {bindings}{body} w3cos_core::Value::Undefined }}) }}"
                    );
                }
                let params = arrow
                    .params
                    .iter()
                    .map(|p| self.lower_pat(p))
                    .collect::<Vec<_>>()
                    .join(", ");
                let body = match arrow.body.as_ref() {
                    BlockStmtOrExpr::Expr(e) => self.lower_expr(e),
                    BlockStmtOrExpr::BlockStmt(b) => {
                        let mut ctx = LowerCtx::new(self.renames.clone());
                        ctx.indent = self.indent + 4;
                        ctx.lower_stmts(&b.stmts)
                    }
                };
                format!("|{params}| {{ {body} }}")
            }
            Expr::Object(obj) => {
                if obj.props.is_empty() {
                    return "w3cos_core::js_object! {}".to_string();
                }
                if obj
                    .props
                    .iter()
                    .any(|property| matches!(property, PropOrSpread::Spread(_)))
                {
                    let parts = obj
                        .props
                        .iter()
                        .filter_map(|property| match property {
                            PropOrSpread::Spread(spread) => Some(self.lower_expr(&spread.expr)),
                            PropOrSpread::Prop(property) => match property.as_ref() {
                                Prop::KeyValue(key_value) => Some(format!(
                                    "w3cos_core::js_object! {{ {} => {} }}",
                                    self.lower_object_key(&key_value.key),
                                    self.lower_expr(&key_value.value)
                                )),
                                Prop::Shorthand(identifier) => {
                                    let key = identifier.sym.to_string();
                                    Some(format!(
                                        "w3cos_core::js_object! {{ {key:?} => {} }}",
                                        self.resolve_js_value(&key)
                                    ))
                                }
                                _ => None,
                            },
                        })
                        .collect::<Vec<_>>()
                        .join(", ");
                    return format!("w3cos_core::Value::object_from_parts(vec![{parts}])");
                }
                let fields = obj
                    .props
                    .iter()
                    .filter_map(|prop| match prop {
                        PropOrSpread::Prop(p) => match p.as_ref() {
                            Prop::KeyValue(kv) => {
                                let key = self.lower_object_key(&kv.key);
                                let val = self.lower_expr(&kv.value);
                                Some(format!("{key} => {val}"))
                            }
                            Prop::Shorthand(ident) => {
                                let key = ident.sym.to_string();
                                Some(format!("{key:?} => {}", self.resolve_js_value(&key)))
                            }
                            Prop::Method(method) => {
                                let key = self.lower_object_key(&method.key);
                                let params = method
                                    .function
                                    .params
                                    .iter()
                                    .map(|parameter| parameter.pat.clone())
                                    .collect::<Vec<_>>();
                                let body = method
                                    .function
                                    .body
                                    .as_ref()
                                    .map(|body| body.stmts.as_slice())
                                    .unwrap_or_default();
                                Some(format!(
                                    "{key} => {}",
                                    self.lower_dynamic_function_value(&params, body)
                                ))
                            }
                            Prop::Getter(getter) => {
                                let key = match &getter.key {
                                    PropName::Ident(identifier) => {
                                        format!(
                                            "{:?}",
                                            format!("__w3cos_getter_{}", identifier.sym)
                                        )
                                    }
                                    _ => return None,
                                };
                                let body = getter
                                    .body
                                    .as_ref()
                                    .map(|body| body.stmts.as_slice())
                                    .unwrap_or_default();
                                Some(format!(
                                    "{key} => {}",
                                    self.lower_dynamic_function_value(&[], body)
                                ))
                            }
                            _ => None,
                        },
                        PropOrSpread::Spread(_) => None,
                    })
                    .collect::<Vec<_>>()
                    .join(", ");
                format!("w3cos_core::js_object! {{ {fields} }}")
            }
            Expr::Array(arr) => {
                if arr
                    .elems
                    .iter()
                    .flatten()
                    .any(|element| element.spread.is_some())
                {
                    let mut statements = Vec::new();
                    for element in arr.elems.iter().flatten() {
                        let value = self.lower_expr(&element.expr);
                        if element.spread.is_some() {
                            if self.dynamic_values {
                                statements
                                    .push(format!("__w3cos_array_items.extend(({value}).iter());"));
                            } else {
                                statements.push(format!(
                                    "__w3cos_array_items.extend(({value}).into_iter());"
                                ));
                            }
                        } else {
                            statements.push(format!("__w3cos_array_items.push({value});"));
                        }
                    }
                    let finish = if self.dynamic_values {
                        "w3cos_core::Value::array(__w3cos_array_items)"
                    } else {
                        "__w3cos_array_items"
                    };
                    return format!(
                        "{{ let mut __w3cos_array_items = Vec::new(); {} {finish} }}",
                        statements.join(" ")
                    );
                }
                let items = arr
                    .elems
                    .iter()
                    .filter_map(|e| e.as_ref().map(|el| self.lower_expr(&el.expr)))
                    .collect::<Vec<_>>()
                    .join(", ");
                if self.dynamic_values {
                    format!("w3cos_core::Value::array(vec![{items}])")
                } else {
                    format!("vec![{items}]")
                }
            }
            Expr::Tpl(tpl) => {
                let mut value = "w3cos_core::Value::from(\"\")".to_string();
                for (i, quasi) in tpl.quasis.iter().enumerate() {
                    let raw = quasi.raw.to_string();
                    if !raw.is_empty() {
                        value = format!(
                            "w3cos_core::intrinsics::add(&{value}, &w3cos_core::Value::from({raw:?}))"
                        );
                    }
                    if i < tpl.exprs.len() {
                        value = format!(
                            "w3cos_core::intrinsics::add(&{value}, &{})",
                            self.lower_expr(&tpl.exprs[i])
                        );
                    }
                }
                if self.dynamic_values {
                    value
                } else {
                    format!("{value}.to_js_string()")
                }
            }
            Expr::This(_) => {
                if self.this_name.is_none() && self.dynamic_values {
                    // Top-level/module-scope `this` (undefined in ESM).
                    "w3cos_core::Value::Undefined".to_string()
                } else if self.dynamic_values {
                    // Value position: clone (`__this` is frequently a captured
                    // variable in an `Fn` closure, where moving out is an
                    // error; Value is Rc-cheap to clone).
                    format!(
                        "{}.clone()",
                        self.this_name.clone().unwrap_or_else(|| "self".to_string())
                    )
                } else {
                    self.this_name.clone().unwrap_or_else(|| "self".to_string())
                }
            }
            Expr::SuperProp(super_prop) => {
                if self.dynamic_values {
                    let this = self.this_expr();
                    return match (&self.class_scope, &super_prop.prop) {
                        (Some(scope), _) if scope.parent.is_none() => {
                            "w3cos_core::Value::Undefined /* super without parent */".to_string()
                        }
                        (Some(scope), SuperProp::Ident(ident)) => {
                            let parent = scope.parent.clone().unwrap_or_default();
                            let key = atom_str(&ident.sym);
                            if scope.is_static {
                                // `super.x` in a static member: parent class object.
                                format!(
                                    "w3cos_core::intrinsics::get_property(&{parent}, &w3cos_core::Value::string({key:?}))"
                                )
                            } else {
                                format!(
                                    "w3cos_core::intrinsics::super_get(&{this}, &{parent}, &w3cos_core::Value::string({key:?}))"
                                )
                            }
                        }
                        (Some(scope), SuperProp::Computed(computed)) => {
                            let parent = scope.parent.clone().unwrap_or_default();
                            let key = self.lower_expr(&computed.expr);
                            if scope.is_static {
                                format!("w3cos_core::intrinsics::get_property(&{parent}, &{key})")
                            } else {
                                format!(
                                    "w3cos_core::intrinsics::super_get(&{this}, &{parent}, &{key})"
                                )
                            }
                        }
                        (None, _) => {
                            "w3cos_core::Value::Undefined /* super outside class */".to_string()
                        }
                    };
                }
                "/* super.prop */".to_string()
            }
            Expr::PrivateName(name) => {
                // A bare private name is invalid JavaScript. Valid `#x in obj`
                // expressions are handled by binary-expression lowering.
                let _ = name;
                if self.dynamic_values {
                    "w3cos_core::Value::Undefined".to_string()
                } else {
                    "\"/* invalid private name */\"".to_string()
                }
            }
            Expr::Cond(cond) => {
                let test = self.lower_test(&cond.test);
                let cons = self.lower_expr(&cond.cons);
                let alt = self.lower_expr(&cond.alt);
                format!("if {test} {{ {cons} }} else {{ {alt} }}")
            }
            Expr::TsTypeAssertion(assertion) => self.lower_expr(&assertion.expr),
            Expr::TsConstAssertion(assertion) => self.lower_expr(&assertion.expr),
            Expr::TsNonNull(non_null) => self.lower_expr(&non_null.expr),
            Expr::TsAs(as_expr) => self.lower_expr(&as_expr.expr),
            Expr::TsInstantiation(instantiation) => self.lower_expr(&instantiation.expr),
            Expr::TsSatisfies(satisfies) => self.lower_expr(&satisfies.expr),
            Expr::MetaProp(meta) if meta.kind == MetaPropKind::ImportMeta => {
                if self.dynamic_values {
                    "w3cos_core::js_object! { \"env\" => w3cos_core::js_object! { \"DEV\" => false, \"PROD\" => true, \"MODE\" => \"production\" } }".to_string()
                } else {
                    "Default::default() /* import.meta */".to_string()
                }
            }
            Expr::Await(await_expr) => {
                let arg = self.lower_expr(&await_expr.arg);
                if self.dynamic_values {
                    // Generated code is synchronous: `await` degrades to the
                    // operand itself (the promise value flows through; its
                    // resolution is not awaited — recorded limitation).
                    format!("{arg} /* await */")
                } else {
                    format!("{arg}.await")
                }
            }
            Expr::Seq(seq) => {
                let exprs: Vec<String> = seq.exprs.iter().map(|e| self.lower_expr(e)).collect();
                if let Some(last) = exprs.last() {
                    // In Rust, only the last value matters; emit others as statements.
                    let setup: Vec<&String> = exprs.iter().take(exprs.len() - 1).collect();
                    if setup.is_empty() {
                        last.clone()
                    } else {
                        format!(
                            "{{ {}; {} }}",
                            setup
                                .iter()
                                .map(|s| s.as_str())
                                .collect::<Vec<_>>()
                                .join("; "),
                            last
                        )
                    }
                } else {
                    "()".to_string()
                }
            }
            Expr::OptChain(opt) => match opt.base.as_ref() {
                OptChainBase::Member(member) => {
                    let obj = self.lower_expr(&member.obj);
                    if self.dynamic_values {
                        if let MemberProp::PrivateName(name) = &member.prop {
                            let brand = self.private_brand();
                            let name = atom_str(&name.name);
                            return format!(
                                "if {obj}.is_nullish() {{ w3cos_core::Value::Undefined }} else {{ w3cos_core::intrinsics::get_private(&{obj}, &{brand}, &w3cos_core::Value::string({name:?})) }}"
                            );
                        }
                        let property = match &member.prop {
                            MemberProp::Ident(id) => {
                                format!("w3cos_core::Value::string({:?})", id.sym.to_string())
                            }
                            MemberProp::Computed(computed) => self.lower_expr(&computed.expr),
                            MemberProp::PrivateName(_) => unreachable!(),
                        };
                        return format!(
                            "if {obj}.is_nullish() {{ w3cos_core::Value::Undefined }} else {{ w3cos_core::intrinsics::get_property(&{obj}, &{property}) }}"
                        );
                    }
                    let prop = match &member.prop {
                        MemberProp::Ident(id) => format!(".{}", atom_str(&id.sym)),
                        MemberProp::Computed(c) => format!("[{}]", self.lower_expr(&c.expr)),
                        MemberProp::PrivateName(p) => format!(".{}", atom_str(&p.name)),
                    };
                    format!("{obj}.as_ref().map(|v| v{prop})")
                }
                OptChainBase::Call(call) => {
                    let args = call
                        .args
                        .iter()
                        .map(|a| self.lower_argument(&a.expr))
                        .collect::<Vec<_>>()
                        .join(", ");
                    if self.dynamic_values {
                        // Optional calls on a member must retain the base as
                        // the JavaScript receiver. Lowering `obj?.method()` as
                        // `method.call(undefined, ...)` loses `this` (and in
                        // Monaco breaks BracketPairsTree methods). Cache the
                        // receiver so chained getters are also evaluated once.
                        if let Some(member) = optional_call_member(&call.callee) {
                            let receiver = self.lower_expr(&member.obj);
                            let method = match &member.prop {
                                MemberProp::Ident(id) => format!(
                                    "w3cos_core::intrinsics::get_property(&__w3cos_receiver, &w3cos_core::Value::string({:?}))",
                                    id.sym.to_string()
                                ),
                                MemberProp::Computed(computed) => format!(
                                    "{{ let __w3cos_key = {}; w3cos_core::intrinsics::get_property(&__w3cos_receiver, &__w3cos_key) }}",
                                    self.lower_expr(&computed.expr)
                                ),
                                MemberProp::PrivateName(name) => format!(
                                    "w3cos_core::intrinsics::get_private(&__w3cos_receiver, &{}, &w3cos_core::Value::string({:?}))",
                                    self.private_brand(),
                                    atom_str(&name.name)
                                ),
                            };
                            return format!(
                                "{{ let __w3cos_receiver = {receiver}; if __w3cos_receiver.is_nullish() {{ w3cos_core::Value::Undefined }} else {{ let __w3cos_method = {method}; if __w3cos_method.is_nullish() {{ w3cos_core::Value::Undefined }} else {{ w3cos_core::intrinsics::call(&__w3cos_method, __w3cos_receiver.clone(), vec![{args}]) }} }} }}"
                            );
                        }
                        let callee = self.lower_expr(&call.callee);
                        format!(
                            "if {callee}.is_nullish() {{ w3cos_core::Value::Undefined }} else {{ w3cos_core::intrinsics::call(&{callee}, w3cos_core::Value::Undefined, vec![{args}]) }}"
                        )
                    } else {
                        let callee = self.lower_expr(&call.callee);
                        format!("{callee}.map(|f| f({args}))")
                    }
                }
            },
            Expr::Yield(yield_expr) => {
                let arg = yield_expr
                    .arg
                    .as_ref()
                    .map(|a| self.lower_expr(a))
                    .unwrap_or_else(|| "()".to_string());
                format!("/* yield */ {arg}")
            }
            Expr::Fn(fn_expr) => {
                if self.dynamic_values {
                    let params = fn_expr
                        .function
                        .params
                        .iter()
                        .map(|param| param.pat.clone())
                        .collect::<Vec<_>>();
                    let parameter_names = pattern_names(&params);
                    let referenced = fn_expr
                        .function
                        .body
                        .as_ref()
                        .map(|block| stmts_referenced_names(&block.stmts))
                        .unwrap_or_default();
                    let mut captures =
                        capture_names(&self.known_values, &parameter_names, &referenced);
                    self.push_parent_capture(&mut captures);
                    let capture_bindings = captures
                        .iter()
                        .map(|name| format!("let mut {name} = {name}.clone(); "))
                        .collect::<String>();
                    let (bindings, body) = fn_expr
                        .function
                        .body
                        .as_ref()
                        .map(|block| {
                            let mut ctx = self.child_dynamic_ctx();
                            // A function expression has its own dynamic `this`:
                            // rebind it to the closure's receiver parameter.
                            ctx.this_name = Some("__this".to_string());
                            ctx.known_values.extend(captures.iter().cloned());
                            ctx.bind_patterns(&params);
                            ctx.indent = self.indent + 4;
                            ctx.enter_fn_scope(&params, &block.stmts);
                            let bindings = ctx.lower_closure_params(&params);
                            let prologue = ctx.hoist_fn_body_vars(&block.stmts);
                            (
                                bindings,
                                format!("{prologue}{}", ctx.lower_stmts(&block.stmts)),
                            )
                        })
                        .unwrap_or_default();
                    return format!(
                        "{{ {capture_bindings} w3cos_core::Value::function(move |__this, __args| {{ {bindings}{body} w3cos_core::Value::Undefined }}) }}"
                    );
                }
                let params = fn_expr
                    .function
                    .params
                    .iter()
                    .map(|p| self.lower_pat(&p.pat))
                    .collect::<Vec<_>>()
                    .join(", ");
                let body = fn_expr
                    .function
                    .body
                    .as_ref()
                    .map(|b| {
                        let mut ctx = LowerCtx::new(self.renames.clone());
                        ctx.indent = self.indent + 4;
                        ctx.lower_stmts(&b.stmts)
                    })
                    .unwrap_or_default();
                format!("|{params}| {{ {body} }}")
            }
            Expr::Class(class_expr) => {
                if self.dynamic_values {
                    self.lower_class_value(class_expr)
                } else {
                    "/* class expr */ Default::default()".to_string()
                }
            }
            Expr::TaggedTpl(tagged) => {
                let tag = self.lower_expr(&tagged.tag);
                let quasi = self.lower_expr(&Expr::Tpl(*tagged.tpl.clone()));
                format!("{tag}({quasi})")
            }
            Expr::JSXElement(element) => self.lower_jsx_element(element),
            Expr::JSXFragment(fragment) => self.lower_jsx_children(&fragment.children),
            _ => format!(
                "w3cos_runtime::unsupported::error_value(\"JavaScript expression: {}\")",
                expr_kind_name(expr)
            ),
        }
    }

    fn lower_jsx_element(&self, element: &JSXElement) -> String {
        let element_type = self.lower_jsx_name(&element.opening.name);
        let props = self.lower_jsx_props(&element.opening.attrs);
        let children = element
            .children
            .iter()
            .filter_map(|child| self.lower_jsx_child(child))
            .collect::<Vec<_>>();
        let props = if children.is_empty() {
            props
        } else {
            let children = format!("w3cos_core::Value::array(vec![{}])", children.join(", "));
            format!(
                "w3cos_core::Value::object_from_parts(vec![{props}, w3cos_core::js_object! {{ \"children\" => {children} }}])"
            )
        };
        format!("w3cos_core::js_object! {{ \"type\" => {element_type}, \"props\" => {props} }}")
    }

    fn lower_jsx_children(&self, children: &[JSXElementChild]) -> String {
        let children = children
            .iter()
            .filter_map(|child| self.lower_jsx_child(child))
            .collect::<Vec<_>>()
            .join(", ");
        format!("w3cos_core::Value::array(vec![{children}])")
    }

    fn lower_jsx_name(&self, name: &JSXElementName) -> String {
        match name {
            JSXElementName::Ident(identifier) => {
                let original = identifier.sym.to_string();
                let name = atom_str(&identifier.sym);
                if name.chars().next().is_some_and(char::is_lowercase) {
                    format!("w3cos_core::Value::from({name:?})")
                } else {
                    self.resolve_js_value(&original)
                }
            }
            JSXElementName::JSXMemberExpr(member) => self.lower_jsx_member_name(member),
            JSXElementName::JSXNamespacedName(name) => format!(
                "w3cos_core::Value::from({:?})",
                format!("{}:{}", name.ns.sym, name.name.sym)
            ),
        }
    }

    fn lower_jsx_member_name(&self, member: &JSXMemberExpr) -> String {
        let object = match &member.obj {
            JSXObject::Ident(identifier) => self.resolve_js_value(&identifier.sym.to_string()),
            JSXObject::JSXMemberExpr(member) => self.lower_jsx_member_name(member),
        };
        format!(
            "w3cos_core::intrinsics::get_property(&{object}, &w3cos_core::Value::string({:?}))",
            atom_str(&member.prop.sym)
        )
    }

    fn lower_jsx_props(&self, attributes: &[JSXAttrOrSpread]) -> String {
        if attributes.is_empty() {
            return "w3cos_core::js_object! {}".to_string();
        }
        let parts = attributes
            .iter()
            .filter_map(|attribute| match attribute {
                JSXAttrOrSpread::SpreadElement(spread) => Some(self.lower_expr(&spread.expr)),
                JSXAttrOrSpread::JSXAttr(attribute) => {
                    let key = match &attribute.name {
                        JSXAttrName::Ident(identifier) => atom_str(&identifier.sym),
                        JSXAttrName::JSXNamespacedName(name) => {
                            format!("{}:{}", name.ns.sym, name.name.sym)
                        }
                    };
                    let value = match attribute.value.as_ref() {
                        None => "w3cos_core::Value::Bool(true)".to_string(),
                        Some(JSXAttrValue::Str(value)) => {
                            format!(
                                "w3cos_core::Value::from({:?})",
                                wtf8_to_string(&value.value)
                            )
                        }
                        Some(JSXAttrValue::JSXExprContainer(container)) => match &container.expr {
                            JSXExpr::Expr(expression) => self.lower_expr(expression),
                            JSXExpr::JSXEmptyExpr(_) => "w3cos_core::Value::Undefined".to_string(),
                        },
                        Some(JSXAttrValue::JSXElement(element)) => self.lower_jsx_element(element),
                        Some(JSXAttrValue::JSXFragment(fragment)) => {
                            self.lower_jsx_children(&fragment.children)
                        }
                    };
                    Some(format!("w3cos_core::js_object! {{ {key:?} => {value} }}"))
                }
            })
            .collect::<Vec<_>>();
        if parts.len() == 1 {
            parts[0].clone()
        } else {
            format!(
                "w3cos_core::Value::object_from_parts(vec![{}])",
                parts.join(", ")
            )
        }
    }

    fn lower_jsx_child(&self, child: &JSXElementChild) -> Option<String> {
        match child {
            JSXElementChild::JSXText(text) => {
                let value = text.value.split_whitespace().collect::<Vec<_>>().join(" ");
                (!value.is_empty()).then(|| format!("w3cos_core::Value::from({value:?})"))
            }
            JSXElementChild::JSXExprContainer(container) => match &container.expr {
                JSXExpr::Expr(expression) => Some(self.lower_expr(expression)),
                JSXExpr::JSXEmptyExpr(_) => None,
            },
            JSXElementChild::JSXSpreadChild(spread) => Some(self.lower_expr(&spread.expr)),
            JSXElementChild::JSXElement(element) => Some(self.lower_jsx_element(element)),
            JSXElementChild::JSXFragment(fragment) => {
                Some(self.lower_jsx_children(&fragment.children))
            }
        }
    }

    fn lower_call(&self, call: &CallExpr) -> String {
        // `super(...)` — parent constructor call inside a derived ctor.
        if self.dynamic_values && matches!(call.callee, Callee::Super(_)) {
            let args = call
                .args
                .iter()
                .map(|arg| self.lower_argument(&arg.expr))
                .collect::<Vec<_>>()
                .join(", ");
            let this = self.this_expr();
            return match self.class_scope.as_ref().and_then(|s| s.parent.clone()) {
                Some(parent) => {
                    format!(
                        "w3cos_core::intrinsics::super_construct(&{this}, &{parent}, vec![{args}])"
                    )
                }
                None => {
                    "w3cos_core::Value::Undefined /* super() outside derived ctor */".to_string()
                }
            };
        }
        // `super.method(...)` — parent prototype (or class object) dispatch.
        if self.dynamic_values
            && let Callee::Expr(callee) = &call.callee
            && let Expr::SuperProp(super_prop) = callee.as_ref()
        {
            let args = call
                .args
                .iter()
                .map(|arg| self.lower_argument(&arg.expr))
                .collect::<Vec<_>>()
                .join(", ");
            return self.lower_super_call(super_prop, &args);
        }
        if self.dynamic_values
            && let Callee::Expr(callee) = &call.callee
            && let Expr::Member(member) = callee.as_ref()
            && matches!(&member.prop, MemberProp::Ident(identifier) if identifier.sym == *"forEach")
            && let Some(first) = call.args.first()
            && let Expr::Arrow(arrow) = first.expr.as_ref()
        {
            let object = self.lower_expr(&member.obj);
            let mut ctx = self.child_dynamic_ctx();
            ctx.known_values = self.known_values.clone();
            ctx.bind_patterns(&arrow.params);
            let analysis_body: Vec<Stmt> = match arrow.body.as_ref() {
                BlockStmtOrExpr::Expr(expression) => vec![Stmt::Return(ReturnStmt {
                    span: arrow.span,
                    arg: Some(expression.clone()),
                })],
                BlockStmtOrExpr::BlockStmt(block) => block.stmts.clone(),
            };
            ctx.enter_fn_scope(&arrow.params, &analysis_body);
            let mut bindings = String::new();
            let mut fixups = Vec::new();
            // forEach callbacks receive (item, index, array); the loop drives
            // the first two, anything further is Undefined.
            for (index, pattern) in arrow.params.iter().enumerate() {
                let source = match index {
                    0 => "__item".to_string(),
                    1 => "w3cos_core::Value::Number(__index as f64)".to_string(),
                    _ => "w3cos_core::Value::Undefined".to_string(),
                };
                ctx.lower_closure_pattern(pattern, &source, &mut bindings, &mut fixups);
            }
            for fixup in fixups {
                bindings.push_str(&fixup);
                bindings.push(' ');
            }
            let body = match arrow.body.as_ref() {
                BlockStmtOrExpr::Expr(expression) => {
                    format!("{};", ctx.lower_expr(expression))
                }
                BlockStmtOrExpr::BlockStmt(block) => {
                    let prologue = ctx.hoist_fn_body_vars(&block.stmts);
                    format!("{prologue}{}", ctx.lower_stmts(&block.stmts))
                }
            };
            return format!(
                "{{ for (__index, __item) in {object}.iter().enumerate() {{ {bindings}{body} }} w3cos_core::Value::Undefined }}"
            );
        }
        if self.dynamic_values
            && let Callee::Expr(callee) = &call.callee
            && let Expr::Member(member) = callee.as_ref()
        {
            let object = self.lower_expr(&member.obj);
            if let MemberProp::PrivateName(name) = &member.prop {
                let brand = self.private_brand();
                let name = atom_str(&name.name);
                let args = self.lower_dynamic_argument_vec(&call.args);
                return format!(
                    "{{ let __obj = {object}; let __private = w3cos_core::intrinsics::get_private(&__obj, &{brand}, &w3cos_core::Value::string({name:?})); w3cos_core::intrinsics::call(&__private, __obj, {args}) }}"
                );
            }
            let key = match &member.prop {
                MemberProp::Ident(id) => {
                    format!("w3cos_core::Value::string({:?})", id.sym.to_string())
                }
                MemberProp::Computed(computed) => self.lower_expr(&computed.expr),
                MemberProp::PrivateName(_) => unreachable!(),
            };
            let args = self.lower_dynamic_argument_vec(&call.args);
            return format!("w3cos_core::intrinsics::call_method(&{object}, &{key}, {args})");
        }
        let callee = match &call.callee {
            Callee::Expr(e) => self.lower_expr(e),
            Callee::Import(_) if self.dynamic_values => {
                // Dynamic import(): all modules are statically bundled, so
                // degrade to a resolved promise of Undefined (the namespace
                // object cannot be recovered from a dynamic specifier).
                let spec = call
                    .args
                    .first()
                    .map(|a| self.lower_expr(&a.expr))
                    .unwrap_or_else(|| "w3cos_core::Value::Undefined".to_string());
                return format!(
                    "{{ let _ = {spec}; w3cos_core::intrinsics::promise_resolve(vec![w3cos_core::Value::Undefined]) }} /* dynamic import */"
                );
            }
            _ => "/* super/import call */".to_string(),
        };
        let args = call
            .args
            .iter()
            .map(|arg| self.lower_argument(&arg.expr))
            .collect::<Vec<_>>()
            .join(", ");
        let dynamic_args = self
            .dynamic_values
            .then(|| self.lower_dynamic_argument_vec(&call.args));
        if self.dynamic_values
            && let Callee::Expr(expression) = &call.callee
            && let Expr::Ident(identifier) = expression.as_ref()
        {
            let original = identifier.sym.to_string();
            let name = binding_rust_ident(&original);
            if self.class_names.contains(&name) && !self.known_values.contains(&name) {
                // Calling a class without `new` (a TypeError in JS) —
                // approximate via construct() to stay total.
                return format!(
                    "w3cos_core::intrinsics::construct(&{}, {})",
                    self.resolve_js_value(&original),
                    dynamic_args.as_ref().expect("dynamic argument vector")
                );
            }
            if self.value_bindings.contains(&name) {
                // Function-valued variable: call the Value, not a Rust fn.
                let callee = self.resolve_js_value(&original);
                return format!(
                    "w3cos_core::intrinsics::call(&{callee}, w3cos_core::Value::Undefined, {})",
                    dynamic_args.as_ref().expect("dynamic argument vector")
                );
            }
            if self.fn_item_names.contains(&name) {
                // Nested fn item: direct Rust call with the args vector.
                return format!(
                    "{name}({})",
                    dynamic_args.as_ref().expect("dynamic argument vector")
                );
            }
            let is_static = !self.known_values.contains(&name)
                && (self.renames.iter().any(|(local, _)| local == &name)
                    || matches!(original.as_str(), "parseInt" | "parseFloat"));
            if !is_static {
                return format!(
                    "w3cos_core::intrinsics::call(&{callee}, w3cos_core::Value::Undefined, {})",
                    dynamic_args.as_ref().expect("dynamic argument vector")
                );
            }
        }
        if self.dynamic_values {
            let callee = match &call.callee {
                Callee::Expr(expression) => match expression.as_ref() {
                    Expr::Ident(identifier) => {
                        let original = identifier.sym.to_string();
                        let name = binding_rust_ident(&original);
                        // Unbound `parseInt` / `parseFloat` / `Error` are the
                        // imported Rust items (`parseInt`, `ErrorValue`).
                        // A real binding of those names calls its escaped alias.
                        if original == "Error" && !self.is_name_shadowed(&name) {
                            "ErrorValue".to_string()
                        } else if matches!(original.as_str(), "parseInt" | "parseFloat")
                            && !self.is_name_shadowed(&name)
                        {
                            original
                        } else {
                            self.resolve_js_name(&original)
                        }
                    }
                    // Non-identifier callees (IIFEs, parenthesized fns) are
                    // Value expressions: invoke through Value::call.
                    _ => {
                        return format!(
                            "w3cos_core::intrinsics::call(&{callee}, w3cos_core::Value::Undefined, {})",
                            dynamic_args.as_ref().expect("dynamic argument vector")
                        );
                    }
                },
                _ => callee,
            };
            format!(
                "{callee}({})",
                dynamic_args.as_ref().expect("dynamic argument vector")
            )
        } else {
            format!("{callee}({args})")
        }
    }

    fn lower_member(&self, member: &MemberExpr) -> String {
        let obj = self.lower_expr(&member.obj);
        if self.dynamic_values {
            return match &member.prop {
                MemberProp::Ident(id) => format!(
                    "w3cos_core::intrinsics::get_property_checked(&{obj}, &w3cos_core::Value::string({:?}))",
                    id.sym.to_string()
                ),
                MemberProp::Computed(computed) => format!(
                    "w3cos_core::intrinsics::get_property_checked(&{obj}, &{})",
                    self.lower_expr(&computed.expr)
                ),
                MemberProp::PrivateName(name) => {
                    let brand = self.private_brand();
                    let name = atom_str(&name.name);
                    format!(
                        "w3cos_core::intrinsics::get_private(&{obj}, &{brand}, &w3cos_core::Value::string({name:?}))"
                    )
                }
            };
        }
        let prop = match &member.prop {
            MemberProp::Ident(id) => format!(".{}", atom_str(&id.sym)),
            MemberProp::Computed(c) => format!("[{}]", self.lower_expr(&c.expr)),
            MemberProp::PrivateName(p) => format!(".{}", atom_str(&p.name)),
        };
        format!("{obj}{prop}")
    }

    fn lower_argument(&self, expression: &Expr) -> String {
        let value = self.lower_expr(expression);
        if self.dynamic_values {
            format!("{value}.clone()")
        } else {
            value
        }
    }

    fn lower_dynamic_argument_vec(&self, arguments: &[ExprOrSpread]) -> String {
        if !arguments.iter().any(|argument| argument.spread.is_some()) {
            let arguments = arguments
                .iter()
                .map(|argument| self.lower_argument(&argument.expr))
                .collect::<Vec<_>>()
                .join(", ");
            return format!("vec![{arguments}]");
        }

        let statements = arguments
            .iter()
            .map(|argument| {
                let value = self.lower_expr(&argument.expr);
                if argument.spread.is_some() {
                    format!("__w3cos_call_args.extend(({value}).iter());")
                } else {
                    format!("__w3cos_call_args.push({value}.clone());")
                }
            })
            .collect::<Vec<_>>()
            .join(" ");
        format!("{{ let mut __w3cos_call_args = Vec::new(); {statements} __w3cos_call_args }}")
    }

    fn lower_lit(&self, lit: &Lit) -> String {
        if self.dynamic_values {
            return match lit {
                Lit::Str(value) => format!(
                    "w3cos_core::Value::from({:?})",
                    wtf8_to_string(&value.value)
                ),
                Lit::Num(value) => {
                    format!("w3cos_core::Value::Number({:?})", value.value)
                }
                Lit::Bool(value) => format!("w3cos_core::Value::Bool({})", value.value),
                Lit::Null(_) => "w3cos_core::Value::Null".to_string(),
                Lit::Regex(value) => format!(
                    "w3cos_core::regexp::create({:?}, {:?})",
                    wtf8_to_string(&value.exp),
                    wtf8_to_string(&value.flags)
                ),
                Lit::BigInt(value) => {
                    format!("w3cos_core::bigint::parse({:?})", value.value.to_string())
                }
                _ => "w3cos_core::Value::Undefined".to_string(),
            };
        }
        match lit {
            Lit::Str(s) => {
                let raw = wtf8_to_string(&s.value);
                format!("\"{}\"", raw.replace('\\', "\\\\").replace('"', "\\\""))
            }
            Lit::Num(n) => {
                if n.value.fract() == 0.0 && n.value.abs() < i64::MAX as f64 {
                    format!("{}", n.value as i64)
                } else {
                    format!("{}f64", n.value)
                }
            }
            Lit::Bool(b) => format!("{}", b.value),
            Lit::Null(_) => "None".to_string(),
            Lit::BigInt(b) => format!("/* BigInt({}) */0", b.value),
            Lit::Regex(r) => {
                let exp = wtf8_to_string(&r.exp);
                let flags = wtf8_to_string(&r.flags);
                format!("/* regex /{exp}/{flags} */\"\"")
            }
            Lit::JSXText(t) => {
                let val = wtf8_to_string(&t.value);
                format!("\"{val}\"")
            }
        }
    }

    fn lower_pat(&self, pat: &Pat) -> String {
        match pat {
            Pat::Ident(i) => binding_rust_ident(&i.id.sym.to_string()),
            Pat::Array(arr) => {
                let elems = arr
                    .elems
                    .iter()
                    .map(|e| match e {
                        Some(p) => self.lower_pat(p),
                        None => "_".to_string(),
                    })
                    .collect::<Vec<_>>()
                    .join(", ");
                format!("[{elems}]")
            }
            Pat::Object(obj) => {
                let props = obj
                    .props
                    .iter()
                    .map(|p| match p {
                        ObjectPatProp::Assign(a) => binding_rust_ident(&a.key.sym.to_string()),
                        ObjectPatProp::KeyValue(kv) => self.lower_pat(&kv.value),
                        ObjectPatProp::Rest(r) => format!("..{}", self.lower_pat(&r.arg)),
                    })
                    .collect::<Vec<_>>()
                    .join(", ");
                format!("/* {{ {props} }} */_{}", props.len())
            }
            Pat::Rest(r) => format!("/* ...{} */", self.lower_pat(&r.arg)),
            _ => "_".to_string(),
        }
    }

    /// Bind fn/closure parameters from `__args` at the top of a lowered body.
    /// Default values lower with the CURRENT ctx (enclosing locals, classes,
    /// namespaces, and boxed cells all resolve correctly); params whose name
    /// is boxed get the shared `Rc<RefCell<Value>>` cell.
    ///
    /// Binding is two-phase: all params are bound from their raw `__args`
    /// source first, then defaults are applied as `if x.is_undefined()`
    /// fixups in declaration order. A default value may reference (or close
    /// over) a LATER parameter — deferring application keeps that legal.
    pub(crate) fn lower_closure_params(&self, params: &[Pat]) -> String {
        let mut output = String::new();
        let mut fixups = Vec::new();
        for (index, pattern) in params.iter().enumerate() {
            let source = if matches!(pattern, Pat::Rest(_)) {
                format!("w3cos_core::Value::array(__args.iter().skip({index}).cloned().collect())")
            } else {
                format!("__args.get({index}).cloned().unwrap_or(w3cos_core::Value::Undefined)")
            };
            self.lower_closure_pattern(pattern, &source, &mut output, &mut fixups);
        }
        for fixup in fixups {
            output.push_str(&fixup);
            output.push(' ');
        }
        output
    }

    fn lower_closure_pattern(
        &self,
        pattern: &Pat,
        source: &str,
        output: &mut String,
        fixups: &mut Vec<String>,
    ) {
        match pattern {
            Pat::Ident(ident) => {
                let name = binding_rust_ident(&ident.id.sym.to_string());
                output.push_str(&self.bind_local(&name, source));
                output.push(' ');
            }
            Pat::Array(array) => {
                for (index, element) in array.elems.iter().enumerate() {
                    if let Some(element) = element {
                        let nested = shared_property_get(source, &index.to_string());
                        self.lower_closure_pattern(element, &nested, output, fixups);
                    }
                }
            }
            Pat::Object(object) => {
                for property in &object.props {
                    match property {
                        ObjectPatProp::Assign(assign) => {
                            let name = binding_rust_ident(&assign.key.sym.to_string());
                            let value = shared_property_get(source, &assign.key.sym.to_string());
                            output.push_str(&self.bind_local(&name, &value));
                            output.push(' ');
                            if let Some(default) = &assign.value {
                                let fallback = self.lower_expr(default);
                                let check = self.undefined_check(&name);
                                fixups.push(format!(
                                    "if {check} {{ {} }}",
                                    self.assign_local(&name, &fallback)
                                ));
                            }
                        }
                        ObjectPatProp::KeyValue(key_value) => {
                            let key = match &key_value.key {
                                PropName::Ident(ident) => ident.sym.to_string(),
                                PropName::Str(value) => wtf8_to_string(&value.value),
                                PropName::Num(value) => value.value.to_string(),
                                _ => continue,
                            };
                            let nested = shared_property_get(source, &key);
                            self.lower_closure_pattern(&key_value.value, &nested, output, fixups);
                        }
                        ObjectPatProp::Rest(rest) => {
                            self.lower_closure_pattern(&rest.arg, source, output, fixups)
                        }
                    }
                }
            }
            Pat::Assign(assign) => match assign.left.as_ref() {
                Pat::Ident(ident) => {
                    // Defer the default to the fixup phase (see above).
                    let name = binding_rust_ident(&ident.id.sym.to_string());
                    output.push_str(&self.bind_local(&name, source));
                    output.push(' ');
                    let fallback = self.lower_expr(&assign.right);
                    let check = self.undefined_check(&name);
                    fixups.push(format!(
                        "if {check} {{ {} }}",
                        self.assign_local(&name, &fallback)
                    ));
                }
                left => {
                    // Whole-pattern default (`[a, b] = x ?? []`): the default
                    // selects the source as a whole — keep the inline form.
                    let fallback = self.lower_expr(&assign.right);
                    let nested = format!(
                        "{{ let value = {source}; if value.is_undefined() {{ {fallback} }} else {{ value }} }}"
                    );
                    self.lower_closure_pattern(left, &nested, output, fixups);
                }
            },
            Pat::Rest(rest) => self.lower_closure_pattern(&rest.arg, source, output, fixups),
            _ => {}
        }
    }

    fn lower_prop_name(&self, name: &PropName) -> String {
        match name {
            PropName::Ident(id) => atom_str(&id.sym),
            PropName::Str(s) => {
                let raw = wtf8_to_string(&s.value);
                format!("\"{raw}\"")
            }
            PropName::Num(n) => format!("{}", n.value),
            PropName::Computed(c) => self.lower_expr(&c.expr),
            PropName::BigInt(b) => format!("{}", b.value),
        }
    }

    fn lower_object_key(&self, name: &PropName) -> String {
        match name {
            PropName::Ident(id) => format!("{:?}", id.sym.to_string()),
            PropName::Str(value) => format!("{:?}", wtf8_to_string(&value.value)),
            PropName::Num(value) => format!("{:?}", value.value.to_string()),
            PropName::Computed(value) => {
                format!("{}.to_js_string()", self.lower_expr(&value.expr))
            }
            PropName::BigInt(value) => format!("{:?}", value.value.to_string()),
        }
    }

    fn lower_dynamic_function_value(&self, params: &[Pat], body: &[Stmt]) -> String {
        let parameter_names = pattern_names(params);
        let referenced = stmts_referenced_names(body);
        let mut captures = capture_names(&self.known_values, &parameter_names, &referenced);
        self.push_parent_capture(&mut captures);
        let capture_bindings = captures
            .iter()
            .map(|name| format!("let mut {name} = {name}.clone(); "))
            .collect::<String>();
        let mut ctx = self.child_dynamic_ctx();
        // Object-literal methods have their own dynamic `this` (the receiver).
        ctx.this_name = Some("__this".to_string());
        ctx.known_values.extend(captures.iter().cloned());
        ctx.bind_patterns(params);
        ctx.enter_fn_scope(params, body);
        let bindings = ctx.lower_closure_params(params);
        let prologue = ctx.hoist_fn_body_vars(body);
        let body = format!("{prologue}{}", ctx.lower_stmts(body));
        format!(
            "{{ {capture_bindings} w3cos_core::Value::function(move |__this, __args| {{ {bindings}{body} w3cos_core::Value::Undefined }}) }}"
        )
    }

    /// `super.method(args)` — instance: parent prototype chain dispatch with
    /// the current receiver; static: parent class object access (best effort).
    fn lower_super_call(&self, super_prop: &SuperPropExpr, args: &str) -> String {
        let this = self.this_expr();
        match (&self.class_scope, &super_prop.prop) {
            (Some(scope), _) if scope.parent.is_none() => {
                "w3cos_core::Value::Undefined /* super without parent */".to_string()
            }
            (Some(scope), SuperProp::Ident(ident)) => {
                let parent = scope.parent.clone().unwrap_or_default();
                let key = atom_str(&ident.sym);
                if scope.is_static {
                    format!(
                        "{{ let __super_fn = w3cos_core::intrinsics::get_property(&{parent}, &w3cos_core::Value::string({key:?})); w3cos_core::intrinsics::call(&__super_fn, {this}.clone(), vec![{args}]) }}"
                    )
                } else {
                    format!(
                        "w3cos_core::intrinsics::super_call(&{this}, &{parent}, &w3cos_core::Value::string({key:?}), vec![{args}])"
                    )
                }
            }
            (Some(scope), SuperProp::Computed(computed)) => {
                let parent = scope.parent.clone().unwrap_or_default();
                let key = self.lower_expr(&computed.expr);
                if scope.is_static {
                    format!(
                        "{{ let __key = {key}; let __super_fn = w3cos_core::intrinsics::get_property(&{parent}, &__key); w3cos_core::intrinsics::call(&__super_fn, {this}.clone(), vec![{args}]) }}"
                    )
                } else {
                    format!(
                        "w3cos_core::intrinsics::super_call(&{this}, &{parent}, &{key}, vec![{args}])"
                    )
                }
            }
            (None, _) => "w3cos_core::Value::Undefined /* super outside class */".to_string(),
        }
    }

    /// Lower a class *expression* (named or anonymous, optionally with
    /// `extends <expr>`) to a block expression that eagerly builds the class
    /// object. Method/ctor bodies become inline closures so they can capture
    /// surrounding locals (unlike top-level class declarations, which emit
    /// free functions — see `esm_codegen::emit_class`).
    fn lower_class_value(&self, class_expr: &ClassExpr) -> String {
        let class = &class_expr.class;
        let class_name = class_expr
            .ident
            .as_ref()
            .map(|ident| binding_rust_ident(&ident.sym.to_string()))
            .unwrap_or_else(|| format!("anon{}", class.span.lo.0));
        // The parent expression is evaluated once, in the enclosing scope.
        let parent = class.super_class.as_ref().map(|expr| self.lower_expr(expr));
        let parent_ref = parent.as_ref().map(|_| "__parent".to_string());
        let instance_scope = ClassScope {
            class_name: class_name.clone(),
            brand: "__brand.borrow().clone()".to_string(),
            parent: parent_ref.clone(),
            is_static: false,
        };
        let static_scope = ClassScope {
            class_name: class_name.clone(),
            brand: "__brand.borrow().clone()".to_string(),
            parent: parent_ref,
            is_static: true,
        };

        let mut ctor: Option<(Vec<Pat>, Vec<Stmt>)> = None;
        let mut proto_installs: Vec<String> = Vec::new();
        let mut static_installs: Vec<String> = Vec::new();
        let mut static_inits: Vec<String> = Vec::new();
        let mut field_inits: Vec<String> = Vec::new();
        let mut field_key_defs: Vec<(String, String)> = Vec::new();
        let mut instance_field_key_bindings: Vec<String> = Vec::new();
        let mut field_key_index = 0usize;
        // Names referenced by instance-field initializers (they inline into
        // the ctor closure, which must capture them).
        let mut field_refs: HashSet<String> = HashSet::new();

        for member in &class.body {
            match member {
                ClassMember::Constructor(constructor) => {
                    let params = constructor
                        .params
                        .iter()
                        .filter_map(|param| match param {
                            ParamOrTsParamProp::Param(param) => Some(param.pat.clone()),
                            ParamOrTsParamProp::TsParamProp(_) => None,
                        })
                        .collect();
                    let body = constructor
                        .body
                        .as_ref()
                        .map(|block| block.stmts.clone())
                        .unwrap_or_default();
                    ctor = Some((params, body));
                }
                ClassMember::Method(method) => {
                    let params = method
                        .function
                        .params
                        .iter()
                        .map(|param| param.pat.clone())
                        .collect::<Vec<_>>();
                    let body = method
                        .function
                        .body
                        .as_ref()
                        .map(|block| block.stmts.clone())
                        .unwrap_or_default();
                    let scope = if method.is_static {
                        &static_scope
                    } else {
                        &instance_scope
                    };
                    let closure = self.lower_method_closure(&params, &body, scope);
                    let (target, installs) = if method.is_static {
                        ("__class", &mut static_installs)
                    } else {
                        ("__proto", &mut proto_installs)
                    };
                    let prefix = match method.kind {
                        MethodKind::Method => "",
                        MethodKind::Getter => "__w3cos_getter_",
                        MethodKind::Setter => "__w3cos_setter_",
                    };
                    let key = self.key_arg(prefix, &method.key);
                    installs.push(format!(
                        "w3cos_core::intrinsics::define_method(&{target}, &w3cos_core::Value::string({key}), {closure});"
                    ));
                }
                ClassMember::PrivateMethod(method) => {
                    let params = method
                        .function
                        .params
                        .iter()
                        .map(|param| param.pat.clone())
                        .collect::<Vec<_>>();
                    let body = method
                        .function
                        .body
                        .as_ref()
                        .map(|block| block.stmts.clone())
                        .unwrap_or_default();
                    let scope = if method.is_static {
                        &static_scope
                    } else {
                        &instance_scope
                    };
                    let closure = self.lower_method_closure(&params, &body, scope);
                    let key = atom_str(&method.key.name);
                    let install = match method.kind {
                        MethodKind::Method => format!(
                            "w3cos_core::intrinsics::define_private_method(&__class, &w3cos_core::Value::string({key:?}), {closure});"
                        ),
                        MethodKind::Getter => format!(
                            "w3cos_core::intrinsics::define_private_accessor(&__class, &w3cos_core::Value::string({key:?}), Some({closure}), None);"
                        ),
                        MethodKind::Setter => format!(
                            "w3cos_core::intrinsics::define_private_accessor(&__class, &w3cos_core::Value::string({key:?}), None, Some({closure}));"
                        ),
                    };
                    static_installs.push(install);
                }
                ClassMember::ClassProp(prop) => {
                    let scope = if prop.is_static {
                        &static_scope
                    } else {
                        &instance_scope
                    };
                    if let Some(value) = &prop.value {
                        field_refs.extend(expr_referenced_names(value));
                    }
                    let init = self.lower_field_value(prop.value.as_deref(), scope);
                    let key = if let PropName::Computed(computed) = &prop.key {
                        let binding = format!("__field_key_{field_key_index}");
                        field_key_index += 1;
                        field_key_defs.push((binding.clone(), self.lower_expr(&computed.expr)));
                        if !prop.is_static {
                            instance_field_key_bindings.push(binding.clone());
                        }
                        format!("&{binding}.to_js_string()")
                    } else {
                        self.key_arg("", &prop.key)
                    };
                    if prop.is_static {
                        static_inits.push(format!(
                            "w3cos_core::intrinsics::define_field(&__this, &w3cos_core::Value::string({key}), {init});"
                        ));
                    } else {
                        field_inits.push(format!(
                            "w3cos_core::intrinsics::define_field(&__this, &w3cos_core::Value::string({key}), {init});"
                        ));
                    }
                }
                ClassMember::PrivateProp(prop) => {
                    let scope = if prop.is_static {
                        &static_scope
                    } else {
                        &instance_scope
                    };
                    if let Some(value) = &prop.value {
                        field_refs.extend(expr_referenced_names(value));
                    }
                    let init = self.lower_field_value(prop.value.as_deref(), scope);
                    let key = atom_str(&prop.key.name);
                    if prop.is_static {
                        static_inits.push(format!(
                            "w3cos_core::intrinsics::define_private(&__this, &__this, &w3cos_core::Value::string({key:?}), {init});"
                        ));
                    } else {
                        field_inits.push(format!(
                            "w3cos_core::intrinsics::define_private(&__this, &__args[0], &w3cos_core::Value::string({key:?}), {init});"
                        ));
                    }
                }
                ClassMember::StaticBlock(block) => {
                    let mut ctx = self.child_dynamic_ctx();
                    ctx.class_scope = Some(static_scope.clone());
                    ctx.this_name = Some("__this".to_string());
                    // Static blocks run inline in the class-value block:
                    // enclosing locals stay visible here.
                    ctx.known_values = self.known_values.clone();
                    ctx.enter_fn_scope(&[], &block.body.stmts);
                    let body = ctx.lower_stmts(&block.body.stmts);
                    static_inits.push(format!("{{ {body} }}"));
                }
                // Index signatures, empty members, accessors: not lowered.
                _ => {}
            }
        }

        let derived = parent.is_some();
        let field_initializer = if field_inits.is_empty() {
            "w3cos_core::Value::Undefined".to_string()
        } else {
            let mut captures = capture_names(&self.known_values, &HashSet::new(), &field_refs);
            if parent.is_some() && !captures.iter().any(|name| name == "__parent") {
                captures.push("__parent".to_string());
            }
            captures.sort();
            let capture_bindings = captures
                .iter()
                .map(|name| format!("let mut {name} = {name}.clone(); "))
                .chain(
                    instance_field_key_bindings
                        .iter()
                        .map(|name| format!("let {name} = {name}.clone(); ")),
                )
                .chain(std::iter::once(
                    "let __brand = __brand.clone(); ".to_string(),
                ))
                .collect::<String>();
            let fields = field_inits.join(" ");
            format!(
                "{{ {capture_bindings} w3cos_core::Value::function(move |__this: w3cos_core::Value, __args: Vec<w3cos_core::Value>| -> w3cos_core::Value {{ let _ = &__args; {fields} w3cos_core::Value::Undefined }}) }}"
            )
        };
        let ctor_closure = match &ctor {
            Some((params, body)) => self.lower_ctor_closure(params, body, &instance_scope),
            None if derived => {
                // Derived class without a ctor: forward all args to super.
                let mut captures =
                    capture_names(&self.known_values, &HashSet::new(), &HashSet::new());
                if !captures.iter().any(|name| name == "__parent") {
                    captures.push("__parent".to_string());
                }
                captures.sort();
                let capture_bindings = captures
                    .iter()
                    .map(|name| format!("let mut {name} = {name}.clone(); "))
                    .collect::<String>();
                format!(
                    "{{ {capture_bindings} w3cos_core::Value::function(move |__this: w3cos_core::Value, __args: Vec<w3cos_core::Value>| -> w3cos_core::Value {{ w3cos_core::intrinsics::super_construct(&__this, &__parent, __args); __this }}) }}"
                )
            }
            None => {
                let captures = capture_names(&self.known_values, &HashSet::new(), &HashSet::new());
                let capture_bindings = captures
                    .iter()
                    .map(|name| format!("let mut {name} = {name}.clone(); "))
                    .collect::<String>();
                format!(
                    "{{ {capture_bindings} w3cos_core::Value::function(move |__this: w3cos_core::Value, __args: Vec<w3cos_core::Value>| -> w3cos_core::Value {{ let _ = &__args; __this }}) }}"
                )
            }
        };

        let mut out = String::from("{ ");
        out.push_str(
            "let __brand = std::rc::Rc::new(std::cell::RefCell::new(w3cos_core::Value::Undefined)); ",
        );
        if let Some(parent_expr) = &parent {
            out.push_str(&format!("let __parent = {parent_expr}; "));
        }
        for (binding, expression) in &field_key_defs {
            out.push_str(&format!("let {binding} = {expression}; "));
        }
        out.push_str(&format!("let __ctor = {ctor_closure}; "));
        out.push_str(&format!("let __initializer = {field_initializer}; "));
        if derived {
            out.push_str(
                "let __class = w3cos_core::intrinsics::create_class_with_initializer(&__ctor, Some(&__parent), &__initializer); ",
            );
        } else {
            out.push_str("let __class = w3cos_core::intrinsics::create_class_with_initializer(&__ctor, None, &__initializer); ");
        }
        out.push_str("*__brand.borrow_mut() = __class.clone(); ");
        out.push_str("let __proto = w3cos_core::intrinsics::get_property(&__class, &w3cos_core::Value::string(\"prototype\")); ");
        for install in &proto_installs {
            out.push_str(install);
            out.push(' ');
        }
        for install in &static_installs {
            out.push_str(install);
            out.push(' ');
        }
        if !static_inits.is_empty() {
            out.push_str("{ let __this = __class.clone(); ");
            for init in &static_inits {
                out.push_str(init);
                out.push(' ');
            }
            out.push_str("} ");
        }
        out.push_str("__class }");
        out
    }

    /// Lower a field initializer expression with the given class scope
    /// (`this` is available: the instance, or the class object when static).
    /// Field initializers run inside the ctor/init closures, so enclosing
    /// locals stay visible (and captured) here.
    fn lower_field_value(&self, value: Option<&Expr>, scope: &ClassScope) -> String {
        let Some(value) = value else {
            return "w3cos_core::Value::Undefined".to_string();
        };
        let mut ctx = self.child_dynamic_ctx();
        ctx.class_scope = Some(scope.clone());
        ctx.this_name = Some("__this".to_string());
        ctx.known_values = self.known_values.clone();
        ctx.lower_expr(value)
    }

    /// Lower a class-expression method/getter/setter body to an inline
    /// closure value. Captures surrounding locals (cloned) and `__parent`
    /// when the class extends something.
    fn lower_method_closure(&self, params: &[Pat], body: &[Stmt], scope: &ClassScope) -> String {
        let parameter_names = pattern_names(params);
        let referenced = stmts_referenced_names(body);
        let mut captures = capture_names(&self.known_values, &parameter_names, &referenced);
        if scope.parent.is_some() && !captures.iter().any(|name| name == "__parent") {
            captures.push("__parent".to_string());
        }
        captures.sort();
        let capture_bindings = captures
            .iter()
            .map(|name| format!("let mut {name} = {name}.clone(); "))
            .chain(std::iter::once(
                "let __brand = __brand.clone(); ".to_string(),
            ))
            .collect::<String>();
        let mut ctx = self.child_dynamic_ctx();
        ctx.class_scope = Some(scope.clone());
        ctx.this_name = Some("__this".to_string());
        ctx.known_values.extend(captures.iter().cloned());
        ctx.bind_patterns(params);
        ctx.enter_fn_scope(params, body);
        let bindings = ctx.lower_closure_params(params);
        let prologue = ctx.hoist_fn_body_vars(body);
        let body = format!("{prologue}{}", ctx.lower_stmts(body));
        format!(
            "{{ {capture_bindings} w3cos_core::Value::function(move |__this: w3cos_core::Value, __args: Vec<w3cos_core::Value>| -> w3cos_core::Value {{ {bindings}{body} w3cos_core::Value::Undefined }}) }}"
        )
    }

    /// Lower a class-expression constructor. Instance-field scheduling is
    /// handled by the shared Core class builder.
    fn lower_ctor_closure(&self, params: &[Pat], body: &[Stmt], scope: &ClassScope) -> String {
        let parameter_names = pattern_names(params);
        let referenced = stmts_referenced_names(body);
        let mut captures = capture_names(&self.known_values, &parameter_names, &referenced);
        if scope.parent.is_some() && !captures.iter().any(|name| name == "__parent") {
            captures.push("__parent".to_string());
        }
        captures.sort();
        let capture_bindings = captures
            .iter()
            .map(|name| format!("let mut {name} = {name}.clone(); "))
            .chain(std::iter::once(
                "let __brand = __brand.clone(); ".to_string(),
            ))
            .collect::<String>();
        let mut ctx = self.child_dynamic_ctx();
        ctx.class_scope = Some(scope.clone());
        ctx.this_name = Some("__this".to_string());
        ctx.known_values.extend(captures.iter().cloned());
        ctx.bind_patterns(params);
        ctx.enter_fn_scope(params, body);
        let bindings = ctx.lower_closure_params(params);
        let prologue = ctx.hoist_fn_body_vars(body);
        let body_code = ctx.lower_stmts(body);
        format!(
            "{{ {capture_bindings} w3cos_core::Value::function(move |__this: w3cos_core::Value, __args: Vec<w3cos_core::Value>| -> w3cos_core::Value {{ {bindings}{prologue}{body_code} __this }}) }}"
        )
    }

    fn lower_dynamic_local_pattern(
        &self,
        pattern: &Pat,
        source: &str,
        lines: &mut Vec<String>,
        indent: usize,
    ) {
        let pad = " ".repeat(indent);
        match pattern {
            Pat::Ident(ident) => {
                let name = binding_rust_ident(&ident.id.sym.to_string());
                lines.push(format!("{pad}{}", self.bind_local(&name, source)));
            }
            Pat::Array(array) => {
                for (index, element) in array.elems.iter().enumerate() {
                    if let Some(element) = element {
                        let nested = shared_property_get(source, &index.to_string());
                        self.lower_dynamic_local_pattern(element, &nested, lines, indent);
                    }
                }
            }
            Pat::Object(object) => {
                let excluded = object_pattern_excluded_keys(object);
                for property in &object.props {
                    match property {
                        ObjectPatProp::Assign(assign) => {
                            let name = binding_rust_ident(&assign.key.sym.to_string());
                            let value = shared_property_get(source, &assign.key.sym.to_string());
                            let bound = if let Some(default) = &assign.value {
                                let fallback = self.lower_expr(default);
                                format!(
                                    "{{ let value = {value}; if value.is_undefined() {{ {fallback} }} else {{ value }} }}"
                                )
                            } else {
                                value
                            };
                            lines.push(format!("{pad}{}", self.bind_local(&name, &bound)));
                        }
                        ObjectPatProp::KeyValue(key_value) => {
                            let key = match &key_value.key {
                                PropName::Ident(ident) => ident.sym.to_string(),
                                PropName::Str(value) => wtf8_to_string(&value.value),
                                PropName::Num(value) => value.value.to_string(),
                                _ => continue,
                            };
                            let nested = shared_property_get(source, &key);
                            self.lower_dynamic_local_pattern(
                                &key_value.value,
                                &nested,
                                lines,
                                indent,
                            );
                        }
                        ObjectPatProp::Rest(rest) => {
                            let rest_source = format!(
                                "w3cos_core::intrinsics::object_rest(&{source}, &[{excluded}])"
                            );
                            self.lower_dynamic_local_pattern(&rest.arg, &rest_source, lines, indent)
                        }
                    }
                }
            }
            Pat::Assign(assign) => {
                let fallback = self.lower_expr(&assign.right);
                let value = format!(
                    "{{ let value = {source}; if value.is_undefined() {{ {fallback} }} else {{ value }} }}"
                );
                self.lower_dynamic_local_pattern(&assign.left, &value, lines, indent);
            }
            Pat::Rest(rest) => self.lower_dynamic_local_pattern(&rest.arg, source, lines, indent),
            _ => {}
        }
    }

    /// Assignment-form destructuring for `[a, b] = arr` / `({x, y} = obj)`
    /// (no `let`: the bindings already exist in the enclosing scope).
    fn lower_dynamic_assign_target(
        &self,
        target: &AssignTarget,
        source: &str,
        lines: &mut Vec<String>,
    ) {
        match target {
            AssignTarget::Simple(simple) => match simple {
                SimpleAssignTarget::Ident(ident) => {
                    let name = binding_rust_ident(&ident.id.sym.to_string());
                    lines.push(self.assign_local(&name, source));
                }
                SimpleAssignTarget::Member(member) => {
                    let object = self.lower_expr(&member.obj);
                    if let MemberProp::PrivateName(name) = &member.prop {
                        let brand = self.private_brand();
                        let name = atom_str(&name.name);
                        lines.push(format!(
                            "w3cos_core::intrinsics::set_private(&{object}, &{brand}, &w3cos_core::Value::string({name:?}), {source});"
                        ));
                        return;
                    }
                    let key = match &member.prop {
                        MemberProp::Ident(ident) => format!("{:?}", ident.sym.to_string()),
                        MemberProp::Computed(computed) => {
                            format!("{}.to_js_string()", self.lower_expr(&computed.expr))
                        }
                        MemberProp::PrivateName(_) => unreachable!(),
                    };
                    lines.push(format!(
                        "w3cos_core::intrinsics::set_property(&{object}, &w3cos_core::Value::string({key}), {source});"
                    ));
                }
                _ => {}
            },
            AssignTarget::Pat(pat) => match pat {
                AssignTargetPat::Array(array) => {
                    for (index, element) in array.elems.iter().enumerate() {
                        if let Some(element) = element {
                            let nested = shared_property_get(source, &index.to_string());
                            self.lower_dynamic_assign_pattern(element, &nested, lines);
                        }
                    }
                }
                AssignTargetPat::Object(object) => {
                    for property in &object.props {
                        match property {
                            ObjectPatProp::Assign(assign) => {
                                let name = binding_rust_ident(&assign.key.sym.to_string());
                                let value =
                                    shared_property_get(source, &assign.key.sym.to_string());
                                let assigned = if let Some(default) = &assign.value {
                                    let fallback = self.lower_expr(default);
                                    format!(
                                        "{{ let value = {value}; if value.is_undefined() {{ {fallback} }} else {{ value }} }}"
                                    )
                                } else {
                                    value
                                };
                                lines.push(self.assign_local(&name, &assigned));
                            }
                            ObjectPatProp::KeyValue(key_value) => {
                                let key = match &key_value.key {
                                    PropName::Ident(ident) => ident.sym.to_string(),
                                    PropName::Str(value) => wtf8_to_string(&value.value),
                                    PropName::Num(value) => value.value.to_string(),
                                    _ => continue,
                                };
                                let nested = shared_property_get(source, &key);
                                self.lower_dynamic_assign_pattern(&key_value.value, &nested, lines);
                            }
                            ObjectPatProp::Rest(rest) => {
                                self.lower_dynamic_assign_pattern(&rest.arg, source, lines)
                            }
                        }
                    }
                }
                AssignTargetPat::Invalid(_) => {}
            },
        }
    }

    /// The `Pat`-based recursion backing [`Self::lower_dynamic_assign_target`].
    fn lower_dynamic_assign_pattern(&self, pattern: &Pat, source: &str, lines: &mut Vec<String>) {
        match pattern {
            Pat::Ident(ident) => {
                let name = binding_rust_ident(&ident.id.sym.to_string());
                lines.push(self.assign_local(&name, source));
            }
            Pat::Array(array) => {
                for (index, element) in array.elems.iter().enumerate() {
                    if let Some(element) = element {
                        let nested = shared_property_get(source, &index.to_string());
                        self.lower_dynamic_assign_pattern(element, &nested, lines);
                    }
                }
            }
            Pat::Object(object) => {
                for property in &object.props {
                    match property {
                        ObjectPatProp::Assign(assign) => {
                            let name = binding_rust_ident(&assign.key.sym.to_string());
                            let value = shared_property_get(source, &assign.key.sym.to_string());
                            let assigned = if let Some(default) = &assign.value {
                                let fallback = self.lower_expr(default);
                                format!(
                                    "{{ let value = {value}; if value.is_undefined() {{ {fallback} }} else {{ value }} }}"
                                )
                            } else {
                                value
                            };
                            lines.push(self.assign_local(&name, &assigned));
                        }
                        ObjectPatProp::KeyValue(key_value) => {
                            let key = match &key_value.key {
                                PropName::Ident(ident) => ident.sym.to_string(),
                                PropName::Str(value) => wtf8_to_string(&value.value),
                                PropName::Num(value) => value.value.to_string(),
                                _ => continue,
                            };
                            let nested = shared_property_get(source, &key);
                            self.lower_dynamic_assign_pattern(&key_value.value, &nested, lines);
                        }
                        ObjectPatProp::Rest(rest) => {
                            self.lower_dynamic_assign_pattern(&rest.arg, source, lines)
                        }
                    }
                }
            }
            Pat::Assign(assign) => {
                let fallback = self.lower_expr(&assign.right);
                let value = format!(
                    "{{ let value = {source}; if value.is_undefined() {{ {fallback} }} else {{ value }} }}"
                );
                self.lower_dynamic_assign_pattern(&assign.left, &value, lines);
            }
            Pat::Rest(rest) => self.lower_dynamic_assign_pattern(&rest.arg, source, lines),
            _ => {}
        }
    }
}

/// The dynamic lowerer used to clone every value visible in the surrounding
/// function into every generated Rust closure. JavaScript engines trace only
/// actual lexical captures; reproducing the all-values behavior with `Rc`
/// both bloats callback environments and can create otherwise-unreachable
/// cycles. The body is lowered with all candidates in scope first, then the
/// emitted Rust identifiers provide an exact conservative capture filter.
fn referenced_captures(mut candidates: Vec<String>, body: &str) -> Vec<String> {
    candidates.retain(|candidate| contains_rust_identifier(body, candidate));
    candidates.sort_unstable();
    candidates
}

fn contains_rust_identifier(source: &str, identifier: &str) -> bool {
    source.match_indices(identifier).any(|(start, _)| {
        let end = start + identifier.len();
        let before = source[..start].chars().next_back();
        let after = source[end..].chars().next();
        !before.is_some_and(|ch| ch == '_' || ch.is_ascii_alphanumeric())
            && !after.is_some_and(|ch| ch == '_' || ch.is_ascii_alphanumeric())
    })
}

fn lower_flow_control_target(
    keyword: &str,
    default_target: Option<&str>,
    named_targets: &[(String, String)],
) -> String {
    lower_flow_control_target_or(
        keyword,
        default_target,
        named_targets,
        &format!("panic!(\"{keyword} escaped a non-{keyword}able try block\");"),
    )
}

fn lower_flow_control_target_or(
    keyword: &str,
    default_target: Option<&str>,
    named_targets: &[(String, String)],
    fallback: &str,
) -> String {
    let mut arms = named_targets
        .iter()
        .rev()
        .map(|(js, rust)| format!("{js:?} => {keyword} '{rust},"))
        .collect::<Vec<_>>();
    arms.push(match default_target {
        Some(rust) => format!("_ => {keyword} '{rust},"),
        None => format!("_ => {{ {fallback} }}"),
    });
    format!("match label {{ {} }}", arms.join(" "))
}

fn lower_closure_params(
    params: &[Pat],
    renames: &[(String, String)],
    value_bindings: &HashSet<String>,
) -> String {
    let mut output = String::new();
    for (index, pattern) in params.iter().enumerate() {
        let source =
            format!("__args.get({index}).cloned().unwrap_or(w3cos_core::Value::Undefined)");
        lower_closure_pattern(pattern, &source, &mut output, renames, value_bindings);
    }
    output
}

/// Collect fn-body-level declaration names for hoisting-style
/// predeclaration: `let`/`const`/`var` declarators AND fn declarations (JS
/// fn declarations hoist to the enclosing fn body's top). Recurses into
/// blocks, loops, if/switch/try bodies, but not into nested functions or
/// classes (a nested fn has its own hoisting scope). Block-scoping shadowing
/// subtleties are traded for totality (closures may reference a binding
/// before its declaration line, e.g. `const d = toDisposable(() => d)`).
fn collect_hoisted_var_names(stmts: &[Stmt], names: &mut HashSet<String>) {
    for stmt in stmts {
        match stmt {
            Stmt::Decl(Decl::Var(var)) => {
                for declarator in &var.decls {
                    collect_pattern_names(&declarator.name, names);
                }
            }
            Stmt::Decl(Decl::Fn(f)) => {
                names.insert(binding_rust_ident(&f.ident.sym.to_string()));
            }
            Stmt::Decl(Decl::Class(c)) => {
                // Class declarations hoist too: forward references (a fn
                // declared before the class but called after it) and class
                // self-references inside methods resolve through the
                // pre-declared slot.
                names.insert(binding_rust_ident(&c.ident.sym.to_string()));
            }
            Stmt::Block(block) => collect_hoisted_var_names(&block.stmts, names),
            Stmt::If(s) => {
                collect_hoisted_var_names(std::slice::from_ref(&s.cons), names);
                if let Some(alt) = &s.alt {
                    collect_hoisted_var_names(std::slice::from_ref(alt), names);
                }
            }
            Stmt::For(s) => {
                if let Some(VarDeclOrExpr::VarDecl(var)) = &s.init {
                    for declarator in &var.decls {
                        collect_pattern_names(&declarator.name, names);
                    }
                }
                collect_hoisted_var_names(std::slice::from_ref(&s.body), names);
            }
            Stmt::ForIn(s) => {
                if let ForHead::VarDecl(var) = &s.left {
                    for declarator in &var.decls {
                        collect_pattern_names(&declarator.name, names);
                    }
                }
                collect_hoisted_var_names(std::slice::from_ref(&s.body), names);
            }
            Stmt::ForOf(s) => {
                if let ForHead::VarDecl(var) = &s.left {
                    for declarator in &var.decls {
                        collect_pattern_names(&declarator.name, names);
                    }
                }
                collect_hoisted_var_names(std::slice::from_ref(&s.body), names);
            }
            Stmt::While(s) => collect_hoisted_var_names(std::slice::from_ref(&s.body), names),
            Stmt::DoWhile(s) => collect_hoisted_var_names(std::slice::from_ref(&s.body), names),
            Stmt::Switch(s) => {
                for case in &s.cases {
                    collect_hoisted_var_names(&case.cons, names);
                }
            }
            Stmt::Try(s) => {
                collect_hoisted_var_names(&s.block.stmts, names);
                if let Some(handler) = &s.handler {
                    collect_hoisted_var_names(&handler.body.stmts, names);
                }
                if let Some(finalizer) = &s.finalizer {
                    collect_hoisted_var_names(&finalizer.stmts, names);
                }
            }
            Stmt::Labeled(s) => collect_hoisted_var_names(std::slice::from_ref(&s.body), names),
            _ => {}
        }
    }
}

/// Return the member reference that supplies an optional call's receiver.
/// SWC wraps chained forms such as `a?.b?.method()` in nested OptChain nodes.
fn optional_call_member(expr: &Expr) -> Option<&MemberExpr> {
    match expr {
        Expr::Member(member) => Some(member),
        Expr::OptChain(chain) => match chain.base.as_ref() {
            OptChainBase::Member(member) => Some(member),
            OptChainBase::Call(_) => None,
        },
        Expr::Paren(paren) => optional_call_member(&paren.expr),
        _ => None,
    }
}

fn pattern_names(patterns: &[Pat]) -> HashSet<String> {
    let mut names = HashSet::new();
    for pattern in patterns {
        collect_pattern_names(pattern, &mut names);
    }
    names
}

fn collect_pattern_names(pattern: &Pat, names: &mut HashSet<String>) {
    match pattern {
        Pat::Ident(identifier) => {
            names.insert(binding_rust_ident(&identifier.id.sym.to_string()));
        }
        Pat::Array(array) => {
            for element in array.elems.iter().flatten() {
                collect_pattern_names(element, names);
            }
        }
        Pat::Object(object) => {
            for property in &object.props {
                match property {
                    ObjectPatProp::Assign(assign) => {
                        names.insert(binding_rust_ident(&assign.key.sym.to_string()));
                    }
                    ObjectPatProp::KeyValue(key_value) => {
                        collect_pattern_names(&key_value.value, names)
                    }
                    ObjectPatProp::Rest(rest) => collect_pattern_names(&rest.arg, names),
                }
            }
        }
        Pat::Assign(assign) => collect_pattern_names(&assign.left, names),
        Pat::Rest(rest) => collect_pattern_names(&rest.arg, names),
        _ => {}
    }
}

fn lower_closure_pattern(
    pattern: &Pat,
    source: &str,
    output: &mut String,
    renames: &[(String, String)],
    value_bindings: &HashSet<String>,
) {
    match pattern {
        Pat::Ident(ident) => output.push_str(&format!(
            "let {} = {source}; ",
            binding_rust_ident(&ident.id.sym.to_string())
        )),
        Pat::Array(array) => {
            for (index, element) in array.elems.iter().enumerate() {
                if let Some(element) = element {
                    let nested = shared_property_get(source, &index.to_string());
                    lower_closure_pattern(element, &nested, output, renames, value_bindings);
                }
            }
        }
        Pat::Object(object) => {
            let excluded = object_pattern_excluded_keys(object);
            for property in &object.props {
                match property {
                    ObjectPatProp::Assign(assign) => {
                        let name = binding_rust_ident(&assign.key.sym.to_string());
                        let value = shared_property_get(source, &assign.key.sym.to_string());
                        if let Some(default) = &assign.value {
                            let ctx = LowerCtx::new_dynamic_with_bindings(
                                renames.to_vec(),
                                value_bindings.clone(),
                            );
                            let fallback = ctx.lower_expr(default);
                            output.push_str(&format!(
                                "let {name} = {{ let value = {value}; if value.is_undefined() {{ {fallback} }} else {{ value }} }}; "
                            ));
                        } else {
                            output.push_str(&format!("let {name} = {value}; "));
                        }
                    }
                    ObjectPatProp::KeyValue(key_value) => {
                        let key = match &key_value.key {
                            PropName::Ident(ident) => ident.sym.to_string(),
                            PropName::Str(value) => wtf8_to_string(&value.value),
                            PropName::Num(value) => value.value.to_string(),
                            _ => continue,
                        };
                        let nested = shared_property_get(source, &key);
                        lower_closure_pattern(
                            &key_value.value,
                            &nested,
                            output,
                            renames,
                            value_bindings,
                        );
                    }
                    ObjectPatProp::Rest(rest) => {
                        let rest_source = format!(
                            "w3cos_core::intrinsics::object_rest(&{source}, &[{excluded}])"
                        );
                        lower_closure_pattern(
                            &rest.arg,
                            &rest_source,
                            output,
                            renames,
                            value_bindings,
                        )
                    }
                }
            }
        }
        Pat::Assign(assign) => {
            let ctx = LowerCtx::new_dynamic_with_bindings(renames.to_vec(), value_bindings.clone());
            let fallback = ctx.lower_expr(&assign.right);
            let nested = format!(
                "{{ let value = {source}; if value.is_undefined() {{ {fallback} }} else {{ value }} }}"
            );
            lower_closure_pattern(&assign.left, &nested, output, renames, value_bindings);
        }
        Pat::Rest(rest) => {
            lower_closure_pattern(&rest.arg, source, output, renames, value_bindings)
        }
        _ => {}
    }
}

fn object_pattern_excluded_keys(object: &ObjectPat) -> String {
    object
        .props
        .iter()
        .filter_map(|property| match property {
            ObjectPatProp::Assign(assign) => Some(assign.key.sym.to_string()),
            ObjectPatProp::KeyValue(key_value) => match &key_value.key {
                PropName::Ident(ident) => Some(ident.sym.to_string()),
                PropName::Str(value) => Some(wtf8_to_string(&value.value)),
                PropName::Num(value) => Some(value.value.to_string()),
                _ => None,
            },
            ObjectPatProp::Rest(_) => None,
        })
        .map(|key| format!("{key:?}"))
        .collect::<Vec<_>>()
        .join(", ")
}
fn atom_str(atom: &impl ToString) -> String {
    sanitize_ident(&atom.to_string())
}

fn shared_property_get(source: &str, key: &str) -> String {
    format!("w3cos_core::intrinsics::get_property(&{source}, &w3cos_core::Value::string({key:?}))")
}

/// Map a compound assignment operator (`+=`, `-=`, ...) to the shared Core
/// intrinsic implementing it. Plain `=` and logical-assign ops return `None`.
fn compound_assign_intrinsic(op: AssignOp) -> Option<&'static str> {
    match op {
        AssignOp::AddAssign => Some("add"),
        AssignOp::SubAssign => Some("subtract"),
        AssignOp::MulAssign => Some("multiply"),
        AssignOp::DivAssign => Some("divide"),
        AssignOp::ModAssign => Some("remainder"),
        AssignOp::ExpAssign => Some("exponentiate"),
        AssignOp::BitAndAssign => Some("bitwise_and"),
        AssignOp::BitOrAssign => Some("bitwise_or"),
        AssignOp::BitXorAssign => Some("bitwise_xor"),
        AssignOp::LShiftAssign => Some("left_shift"),
        AssignOp::RShiftAssign => Some("signed_right_shift"),
        AssignOp::ZeroFillRShiftAssign => Some("unsigned_right_shift"),
        _ => None,
    }
}

/// Wtf8Atom (string literal values) has no Display. Its Debug form is a
/// quoted, escaped string, so decode that representation instead of trimming
/// quotes: `trim_matches` also removed a real trailing `"` from values such
/// as Monaco's `class="` fragment.
fn wtf8_to_string(atom: &impl std::fmt::Debug) -> String {
    let debug = format!("{:?}", atom);
    let value = serde_json::from_str(&debug).unwrap_or_else(|_| {
        debug
            .strip_prefix('"')
            .and_then(|value| value.strip_suffix('"'))
            .unwrap_or(&debug)
            .to_string()
    });
    decode_wtf8_debug_surrogates(&value)
}

fn decode_wtf8_debug_surrogates(value: &str) -> String {
    let mut output = String::with_capacity(value.len());
    let mut rest = value;
    while let Some(start) = rest.find("\\u{") {
        output.push_str(&rest[..start]);
        let candidate = &rest[start + 3..];
        let Some(end) = candidate.find('}') else {
            output.push_str(&rest[start..]);
            return output;
        };
        let parsed = u32::from_str_radix(&candidate[..end], 16).ok();
        if let Some(surrogate @ 0xd800..=0xdfff) = parsed {
            output.push(
                char::from_u32(0xe000 + surrogate - 0xd800)
                    .expect("surrogate sentinel must be a valid scalar value"),
            );
        } else {
            output.push_str(&rest[start..start + 3 + end + 1]);
        }
        rest = &candidate[end + 1..];
    }
    output.push_str(rest);
    output
}

/// Sanitize a JS identifier to be valid Rust: replace `$` with `_d`, leading
/// digits get prefixed with `_`, and Rust keywords, prelude items, and
/// generated helper names get suffixed with `_`.
///
/// The suffix is the only spelling of that binding in generated Rust (the
/// bundled item, its `pub use` alias, and every reference, including split
/// segments). [`binding_rust_ident`] is this function: a second suffix would
/// emit `Ok__`. The JS name is unchanged: runtime `name` properties, export
/// keys, and window property lookups keep the source spelling.
pub fn sanitize_ident(name: &str) -> String {
    if name.is_empty() || name == "_" {
        return "_unused".to_string();
    }
    let mut out = String::with_capacity(name.len());
    for (i, ch) in name.chars().enumerate() {
        if ch == '$' {
            out.push_str("_d");
        } else if i == 0 && ch.is_ascii_digit() {
            out.push('_');
            out.push(ch);
        } else if ch.is_alphanumeric() || ch == '_' {
            out.push(ch);
        } else {
            out.push('_');
        }
    }
    if is_rust_keyword(&out) || generated_rust_ident_reserved(&out) {
        out.push('_');
    }
    out
}

fn is_rust_keyword(name: &str) -> bool {
    matches!(
        name,
        "self"
            | "Self"
            | "super"
            | "crate"
            | "type"
            | "fn"
            | "mod"
            | "pub"
            | "let"
            | "mut"
            | "ref"
            | "use"
            | "impl"
            | "trait"
            | "struct"
            | "enum"
            | "match"
            | "if"
            | "else"
            | "for"
            | "while"
            | "loop"
            | "break"
            | "continue"
            | "return"
            | "where"
            | "as"
            | "in"
            | "move"
            | "async"
            | "await"
            | "dyn"
            | "static"
            | "const"
            | "unsafe"
            | "extern"
            | "true"
            | "false"
            | "override"
            | "final"
            | "try"
            | "yield"
            | "abstract"
            | "become"
            | "box"
            | "do"
            | "macro"
            | "priv"
            | "typeof"
            | "unsized"
            | "virtual"
            | "gen"
    )
}

/// Value and type names the generated module uses unqualified.
///
/// Union of aot-port's prelude/helper set and main's
/// `RESERVED_GENERATED_IDENTS` (primitives, path roots, `use w3cos_core::{…}`
/// imports, and site helpers). A `pub use ... as Ok` in that module shadows
/// `Result::Ok`, so frame code such as `match ... { Ok(__w3cos_value) => ... }`
/// fails with E0532. The same applies to the rest of the prelude (`Clone` for
/// `.clone()`, `drop`, `Default`, `FnOnce`, `String`, …) and to the helpers
/// emitted into every ESM module. Prelude macros are omitted: they occupy a
/// separate namespace. Sorted for `binary_search`.
const RESERVED_GENERATED_IDENTS: &[&str] = &[
    "Array",
    "AsMut",
    "AsRef",
    "AsyncFn",
    "AsyncFnMut",
    "AsyncFnOnce",
    "Box",
    "Clone",
    "Copy",
    "Debug",
    "Default",
    "DoubleEndedIterator",
    "Drop",
    "Eq",
    "Err",
    "Error",
    "ErrorValue",
    "ExactSizeIterator",
    "Extend",
    "Fn",
    "FnMut",
    "FnOnce",
    "From",
    "FromIterator",
    "Future",
    "Hash",
    "Into",
    "IntoFuture",
    "IntoIterator",
    "Iterator",
    "Map",
    "Math",
    "None",
    "Object",
    "Ok",
    "Option",
    "Ord",
    "PartialEq",
    "PartialOrd",
    "RangeError",
    "ResizeObserver",
    "Result",
    "Send",
    "Set",
    "Sized",
    "Some",
    "String",
    "Sync",
    "ToOwned",
    "ToString",
    "TryFrom",
    "TryInto",
    "Unpin",
    "Vec",
    "__W3COS_ESM_STATE",
    "__w3cos_esm_binding",
    "__w3cos_esm_declare_binding",
    "__w3cos_esm_flag_replace",
    "__w3cos_esm_get",
    "__w3cos_esm_get_or_init",
    "__w3cos_esm_instantiate",
    "__w3cos_esm_read_binding",
    "__w3cos_esm_set",
    "__w3cos_esm_state",
    "__w3cos_esm_state_cold",
    "__w3cos_esm_write_binding",
    "__w3cos_site_binding",
    "__w3cos_site_captures",
    "__w3cos_site_value",
    "align_of",
    "align_of_val",
    "char",
    "console",
    "drop",
    "f32",
    "f64",
    "i128",
    "i16",
    "i32",
    "i64",
    "i8",
    "isize",
    "parseFloat",
    "parseInt",
    "size_of",
    "size_of_val",
    "std",
    "str",
    "u128",
    "u16",
    "u32",
    "u64",
    "u8",
    "usize",
    "w3cos_core",
    "w3cos_dom",
    "w3cos_runtime",
];

pub(crate) fn generated_rust_ident_reserved(name: &str) -> bool {
    RESERVED_GENERATED_IDENTS.binary_search(&name).is_ok()
}

/// Rust identifier for a JS binding that shares a scope with generated code.
///
/// Identical to [`sanitize_ident`]. Main applied an extra suffix on top of a
/// keyword-only sanitize; this branch already escapes reserved names inside
/// `sanitize_ident`, so doing it again would emit `Ok__`. JS export strings
/// and property keys are not passed through here.
pub fn binding_rust_ident(name: &str) -> String {
    sanitize_ident(name)
}

/// Best-effort scan for `await` inside a try statement (any of the three
/// bodies). Used to flag the unsound `AssertUnwindSafe`-across-await case.
fn try_has_await(try_stmt: &TryStmt) -> bool {
    stmts_have_await(&try_stmt.block.stmts)
        || try_stmt
            .handler
            .as_ref()
            .is_some_and(|handler| stmts_have_await(&handler.body.stmts))
        || try_stmt
            .finalizer
            .as_ref()
            .is_some_and(|finalizer| stmts_have_await(&finalizer.stmts))
}

fn stmts_have_await(stmts: &[Stmt]) -> bool {
    stmts.iter().any(stmt_has_await)
}

fn stmt_has_await(stmt: &Stmt) -> bool {
    match stmt {
        Stmt::Expr(s) => expr_has_await(&s.expr),
        Stmt::Return(s) => s.arg.as_deref().is_some_and(expr_has_await),
        Stmt::Throw(s) => expr_has_await(&s.arg),
        Stmt::Decl(decl) => decl_has_await(decl),
        Stmt::Block(b) => stmts_have_await(&b.stmts),
        Stmt::If(s) => {
            expr_has_await(&s.test)
                || stmt_has_await(&s.cons)
                || s.alt.as_deref().is_some_and(stmt_has_await)
        }
        Stmt::For(s) => {
            s.init.as_ref().is_some_and(|init| match init {
                VarDeclOrExpr::VarDecl(decl) => decl
                    .decls
                    .iter()
                    .any(|d| d.init.as_deref().is_some_and(expr_has_await)),
                VarDeclOrExpr::Expr(expr) => expr_has_await(expr),
            }) || s.test.as_deref().is_some_and(expr_has_await)
                || s.update.as_deref().is_some_and(expr_has_await)
                || stmt_has_await(&s.body)
        }
        Stmt::While(s) => expr_has_await(&s.test) || stmt_has_await(&s.body),
        Stmt::DoWhile(s) => stmt_has_await(&s.body) || expr_has_await(&s.test),
        Stmt::ForIn(s) => expr_has_await(&s.right) || stmt_has_await(&s.body),
        Stmt::ForOf(s) => expr_has_await(&s.right) || stmt_has_await(&s.body),
        Stmt::Switch(s) => {
            expr_has_await(&s.discriminant)
                || s.cases.iter().any(|case| {
                    case.test.as_deref().is_some_and(expr_has_await) || stmts_have_await(&case.cons)
                })
        }
        Stmt::Try(s) => try_has_await(s),
        Stmt::Labeled(s) => stmt_has_await(&s.body),
        _ => false,
    }
}

fn decl_has_await(decl: &Decl) -> bool {
    match decl {
        Decl::Var(var) => var
            .decls
            .iter()
            .any(|d| d.init.as_deref().is_some_and(expr_has_await)),
        Decl::Fn(f) => f
            .function
            .body
            .as_ref()
            .is_some_and(|b| stmts_have_await(&b.stmts)),
        Decl::Class(c) => class_has_await(&c.class),
        _ => false,
    }
}

fn class_has_await(class: &Class) -> bool {
    class.body.iter().any(|member| match member {
        ClassMember::Constructor(c) => c.body.as_ref().is_some_and(|b| stmts_have_await(&b.stmts)),
        ClassMember::Method(m) => m
            .function
            .body
            .as_ref()
            .is_some_and(|b| stmts_have_await(&b.stmts)),
        ClassMember::PrivateMethod(m) => m
            .function
            .body
            .as_ref()
            .is_some_and(|b| stmts_have_await(&b.stmts)),
        ClassMember::ClassProp(p) => p.value.as_deref().is_some_and(expr_has_await),
        ClassMember::PrivateProp(p) => p.value.as_deref().is_some_and(expr_has_await),
        ClassMember::StaticBlock(b) => stmts_have_await(&b.body.stmts),
        _ => false,
    })
}

fn expr_has_await(expr: &Expr) -> bool {
    match expr {
        Expr::Await(_) => true,
        Expr::Call(call) => {
            call.args.iter().any(|arg| expr_has_await(&arg.expr))
                || matches!(&call.callee, Callee::Expr(callee) if expr_has_await(callee))
        }
        Expr::New(new_expr) => {
            expr_has_await(&new_expr.callee)
                || new_expr
                    .args
                    .as_ref()
                    .is_some_and(|args| args.iter().any(|arg| expr_has_await(&arg.expr)))
        }
        Expr::Member(member) => expr_has_await(&member.obj),
        Expr::Bin(bin) => expr_has_await(&bin.left) || expr_has_await(&bin.right),
        Expr::Unary(unary) => expr_has_await(&unary.arg),
        Expr::Update(update) => expr_has_await(&update.arg),
        Expr::Assign(assign) => expr_has_await(&assign.right),
        Expr::Cond(cond) => {
            expr_has_await(&cond.test) || expr_has_await(&cond.cons) || expr_has_await(&cond.alt)
        }
        Expr::Paren(paren) => expr_has_await(&paren.expr),
        Expr::Seq(seq) => seq.exprs.iter().any(|e| expr_has_await(e)),
        Expr::Tpl(tpl) => tpl.exprs.iter().any(|e| expr_has_await(e)),
        Expr::Arrow(arrow) => match arrow.body.as_ref() {
            BlockStmtOrExpr::BlockStmt(block) => stmts_have_await(&block.stmts),
            BlockStmtOrExpr::Expr(expr) => expr_has_await(expr),
        },
        Expr::Fn(f) => f
            .function
            .body
            .as_ref()
            .is_some_and(|b| stmts_have_await(&b.stmts)),
        Expr::Object(obj) => obj.props.iter().any(|prop| match prop {
            PropOrSpread::Spread(spread) => expr_has_await(&spread.expr),
            PropOrSpread::Prop(prop) => match prop.as_ref() {
                Prop::KeyValue(kv) => expr_has_await(&kv.value),
                Prop::Method(method) => method
                    .function
                    .body
                    .as_ref()
                    .is_some_and(|b| stmts_have_await(&b.stmts)),
                Prop::Getter(getter) => getter
                    .body
                    .as_ref()
                    .is_some_and(|b| stmts_have_await(&b.stmts)),
                Prop::Setter(setter) => setter
                    .body
                    .as_ref()
                    .is_some_and(|b| stmts_have_await(&b.stmts)),
                _ => false,
            },
        }),
        Expr::Array(arr) => arr
            .elems
            .iter()
            .flatten()
            .any(|elem| expr_has_await(&elem.expr)),
        Expr::OptChain(opt) => match opt.base.as_ref() {
            OptChainBase::Member(member) => expr_has_await(&member.obj),
            OptChainBase::Call(call) => {
                expr_has_await(&call.callee)
                    || call.args.iter().any(|arg| expr_has_await(&arg.expr))
            }
        },
        Expr::TaggedTpl(tagged) => {
            expr_has_await(&tagged.tag) || tagged.tpl.exprs.iter().any(|e| expr_has_await(e))
        }
        Expr::Class(class_expr) => class_has_await(&class_expr.class),
        Expr::Yield(yield_expr) => yield_expr.arg.as_deref().is_some_and(expr_has_await),
        _ => false,
    }
}

/// Map an unshadowed bare JS identifier to the Rust expression producing its
/// global value in generated ESM modules. `document`/`window` and friends go
/// to the real jsdom bridge (the fake `w3cos_core::builtins::document` is not
/// used in ESM modules); Promise/JSON/atob and friends map to w3cos-core
/// builtin facades.
fn global_value_expr(name: &str) -> Option<String> {
    let expr = match name {
        "undefined" => "w3cos_core::Value::Undefined".to_string(),
        "NaN" => "w3cos_core::Value::Number(f64::NAN)".to_string(),
        "Infinity" => "w3cos_core::Value::Number(f64::INFINITY)".to_string(),
        "Error" | "EvalError" | "RangeError" | "ReferenceError" | "SyntaxError"
        | "TypeError" | "URIError" | "AggregateError" => {
            format!("w3cos_core::error_class({name:?})")
        }
        "Math" => "w3cos_core::math_value()".to_string(),
        // `Map` as a value: the real ES6 Map class (SameValueZero identity
        // keys, insertion order, prototype-linked instances so
        // `x instanceof Map` works). `new Map(...)` resolves to the same
        // class value and goes through class::construct.
        "Map" => "w3cos_core::collections::map_class()".to_string(),
        "RegExp" => "w3cos_core::regexp::regexp_class()".to_string(),
        "BigInt" => "w3cos_core::bigint::bigint_class()".to_string(),
        // These callable standard globals are created in Core so ordinary
        // AOT and dynamic W3VM Realms cannot drift into separate facades.
        "Array" => "w3cos_core::array_value()".to_string(),
        "Object" => "w3cos_core::object_value()".to_string(),
        "document" => "w3cos_runtime::jsdom::document_value()".to_string(),
        "window" | "self" | "globalThis" => {
            "w3cos_runtime::jsdom::window_value()".to_string()
        }
        // Property globals: read off the jsdom window singleton.
        "navigator" | "localStorage" | "sessionStorage" | "indexedDB" | "IDBKeyRange" | "performance" | "location" | "history"
        | "speechSynthesis"
        | "visualViewport" | "customElements" | "caches" | "scheduler" | "cookieStore"
        | "trustedTypes"
        | "screen" | "crypto" | "navigation" | "launchQueue" | "reportError" | "setImmediate"
        | "MessageChannel" | "__REACT_DEVTOOLS_GLOBAL_HOOK__" => {
            format!(
                "w3cos_core::intrinsics::get_property(&w3cos_runtime::jsdom::window_value(), &w3cos_core::Value::string({name:?}))"
            )
        }
        // Scheduling/utility globals: the jsdom window holds them as function
        // values, so a bare reference is just the property read (calling it
        // goes through the normal `Value::call` path).
        "setTimeout" | "setInterval" | "clearTimeout" | "clearInterval" | "checkDCE"
        | "requestAnimationFrame" | "cancelAnimationFrame" | "queueMicrotask"
        | "requestIdleCallback" | "cancelIdleCallback"
        | "matchMedia" | "getComputedStyle" | "getSelection" | "scrollTo"
        | "scrollBy" | "scroll" | "getScreenDetails" => {
            format!(
                "w3cos_core::intrinsics::get_property(&w3cos_runtime::jsdom::window_value(), &w3cos_core::Value::string({name:?}))"
            )
        }
        "atob" => {
            "w3cos_core::Value::function(|_this, __args| w3cos_core::web::atob(__args))"
                .to_string()
        }
        "btoa" => {
            "w3cos_core::Value::function(|_this, __args| w3cos_core::web::btoa(__args))"
                .to_string()
        }
        "structuredClone" => {
            "w3cos_core::Value::function(|_this, __args| w3cos_core::web::structured_clone(__args))"
                .to_string()
        }
        // Facade objects exposing the builtin entry points as properties, so
        // `Promise.resolve(x)` / `JSON.parse(s)` work through plain member
        // calls (and the facades can be passed around as values).
        "Promise" => "w3cos_core::Value::callable(::std::collections::HashMap::from([(\"resolve\".to_string(), w3cos_core::Value::function(|_this, __args| w3cos_core::intrinsics::promise_resolve(__args))), (\"reject\".to_string(), w3cos_core::Value::function(|_this, __args| w3cos_core::intrinsics::promise_reject(__args))), (\"all\".to_string(), w3cos_core::Value::function(|_this, __args| w3cos_core::intrinsics::promise_all(__args))), (\"race\".to_string(), w3cos_core::Value::function(|_this, __args| w3cos_core::intrinsics::promise_race(__args))), (\"allSettled\".to_string(), w3cos_core::Value::function(|_this, __args| w3cos_core::intrinsics::promise_all_settled(__args))), (\"any\".to_string(), w3cos_core::Value::function(|_this, __args| w3cos_core::intrinsics::promise_any(__args))), (\"withResolvers\".to_string(), w3cos_core::Value::function(|_this, __args| w3cos_core::intrinsics::promise_with_resolvers(__args))), (\"__w3cos_promise_class\".to_string(), w3cos_core::Value::Bool(true))]), |_this, __args| w3cos_core::intrinsics::promise_new(__args))".to_string(),
        "JSON" => "w3cos_core::json_value()".to_string(),
        "Intl" => "w3cos_core::web::intl_value()".to_string(),
        "URL" => "w3cos_core::web::url_class()".to_string(),
        "URLSearchParams" => "w3cos_core::web::url_search_params_class()".to_string(),
        "URLPattern" => "w3cos_core::web::url_pattern_class()".to_string(),
        // `arguments` — the current fn's argument list as an array value.
        // Only valid where `__args` is in scope (lowered fns/closures).
        "arguments" => "w3cos_core::Value::array(__args.clone())".to_string(),
        // Conversion globals as function values: `String(x)`/`Number(x)`/
        // `Boolean(x)`/`isNaN(x)`/`isFinite(x)` work through the normal call
        // path; `String`/`Number` are Core's realm constructors (statics +
        // prototype).
        "String" => "w3cos_core::string_value()".to_string(),
        "Number" => "w3cos_core::number_value()".to_string(),
        "Boolean" => "w3cos_core::boolean_value()".to_string(),
        // As values (`typeof parseFloat`, `[...].map(parseFloat)`, CommonJS
        // modules reading the global); direct calls stay static Rust calls.
        "parseFloat" => "w3cos_core::named_function(\"parseFloat\", 1, |_this, __args| w3cos_core::parseFloat(__args))".to_string(),
        "parseInt" => "w3cos_core::named_function(\"parseInt\", 2, |_this, __args| w3cos_core::parseInt(__args))".to_string(),
        "isNaN" => "w3cos_core::Value::function(|_this, __args| w3cos_core::Value::Bool(__args.first().cloned().unwrap_or(w3cos_core::Value::Undefined).to_number().is_nan()))".to_string(),
        "isFinite" => "w3cos_core::Value::function(|_this, __args| w3cos_core::Value::Bool(__args.first().cloned().unwrap_or(w3cos_core::Value::Undefined).to_number().is_finite()))".to_string(),
        // `Set` as a value: the real ES6 Set class (see Map above);
        // `new Set(...)` routes through class::construct on this class value.
        "Set" => "w3cos_core::collections::set_class()".to_string(),
        // Weak collections and references use Rust weak pointers.
        "WeakMap" => "w3cos_core::collections::weak_map_class()".to_string(),
        "WeakSet" => "w3cos_core::collections::weak_set_class()".to_string(),
        "WeakRef" => "w3cos_core::weak::weak_ref_class()".to_string(),
        "FinalizationRegistry" => {
            "w3cos_core::weak::finalization_registry_class()".to_string()
        }
        "SharedArrayBuffer" => {
            "w3cos_core::binary::shared_array_buffer_class()".to_string()
        }
        "Atomics" => "w3cos_core::binary::atomics_value()".to_string(),
        "ArrayBuffer" => "w3cos_core::binary::array_buffer_class()".to_string(),
        "DataView" => "w3cos_core::binary::data_view_class()".to_string(),
        "Uint8Array" | "Uint8ClampedArray" | "Int8Array" | "Uint16Array"
        | "Int16Array" | "Uint32Array" | "Int32Array" | "Float16Array" | "Float32Array"
        | "Float64Array" | "BigInt64Array" | "BigUint64Array" => {
            format!("w3cos_core::binary::typed_array_class({name:?})")
        }
        // Dynamic Proxy constructor backed by w3cos-core's proxy traps.
        "Proxy" => "w3cos_core::proxy_class()".to_string(),
        "Date" => "w3cos_core::web::date_class()".to_string(),
        "fetch" => "w3cos_runtime::fetch::fetch_function()".to_string(),
        "WebSocket" => {
            "w3cos_core::intrinsics::get_property(&w3cos_runtime::jsdom::window_value(), &w3cos_core::Value::string(\"WebSocket\"))".to_string()
        }
        "Request" | "Response" | "Headers" | "AbortController" | "AbortSignal"
        | "TextEncoder" | "TextDecoder" | "Event" | "CustomEvent" | "EventTarget"
        | "Observable" | "Subscriber"
        | "UIEvent" | "MouseEvent" | "KeyboardEvent" | "PointerEvent" | "WheelEvent"
        | "FocusEvent" | "InputEvent" | "CompositionEvent" | "ClipboardEvent"
        | "DragEvent" | "Touch" | "TouchList" | "TouchEvent" | "AnimationEvent" | "TransitionEvent" | "ErrorEvent"
        | "ProgressEvent" | "MessageEvent" | "HashChangeEvent" | "PopStateEvent"
        | "CloseEvent" | "BlobEvent" | "SubmitEvent" | "FormDataEvent"
        | "ToggleEvent" | "CommandEvent" | "PageTransitionEvent"
        | "PromiseRejectionEvent" | "SecurityPolicyViolationEvent"
        | "TrackEvent" | "MediaStreamTrackEvent" | "StorageEvent"
        | "MediaQueryListEvent"
        | "Node" | "Attr" | "NamedNodeMap" | "Location" | "History" | "Storage"
        | "Performance" | "PerformanceNavigation" | "PerformanceTiming"
        | "Crypto" | "SubtleCrypto" | "DOMStringList" | "EventCounts" | "ValidityState"
        | "CharacterData" | "Text" | "Comment"
        | "DOMStringMap" | "DOMTokenList"
        | "Document" | "Element" | "HTMLElement" | "HTMLAnchorElement" | "HTMLDivElement"
        | "HTMLSpanElement" | "HTMLButtonElement" | "HTMLInputElement"
        | "HTMLTextAreaElement" | "HTMLSelectElement" | "HTMLFormElement"
        | "HTMLImageElement" | "HTMLVideoElement" | "HTMLCanvasElement" | "SVGElement"
        | "SVGSVGElement" | "SVGGElement" | "SVGPathElement" | "SVGRectElement"
        | "SVGCircleElement" | "SVGEllipseElement" | "SVGLineElement"
        | "SVGPolylineElement" | "SVGPolygonElement" | "SVGTextElement"
        | "SVGDefsElement" | "SVGUseElement"
        | "DocumentFragment" | "AbstractRange" | "Range" | "StaticRange"
        | "Selection" | "TreeWalker" | "NodeIterator"
        | "Blob" | "File" | "FileReader" | "FormData"
        | "ImageData" | "Path2D" | "OffscreenCanvas" | "ResizeObserver"
        | "ResizeObserverEntry" | "ResizeObserverSize"
        | "StyleSheet" | "StyleSheetList" | "MediaList"
        | "Geolocation" | "GeolocationCoordinates" | "GeolocationPosition"
        | "GeolocationPositionError"
        | "VisualViewport"
        | "MutationObserver" | "MutationRecord" | "IntersectionObserver" | "PerformanceObserver"
        | "IntersectionObserverEntry"
        | "PerformanceEntry" | "PerformanceMark" | "PerformanceMeasure"
        | "PerformanceObserverEntryList"
        | "PerformanceLongTaskTiming" | "TaskAttributionTiming"
        | "VisibilityStateEntry"
        | "EventSource" | "XMLHttpRequest" | "Notification" | "Clipboard" | "ClipboardItem"
        | "DataTransfer" | "DataTransferItem" | "DataTransferItemList" | "FileList"
        | "Worker" | "SharedWorker" | "MessagePort" | "BroadcastChannel"
        | "CustomElementRegistry" | "Cache" | "CacheStorage" | "Lock" | "LockManager"
        | "TaskController" | "TaskSignal" | "Report" | "ReportingObserver"
        | "WakeLock" | "WakeLockSentinel" | "PermissionStatus" | "NetworkInformation"
        | "Permissions" | "MediaDevices" | "Bluetooth" | "Scheduler"
        | "StorageManager" | "UserActivation" | "MediaMetadata" | "MediaSession"
        | "StorageBucketManager" | "StorageBucket"
        | "BatteryManager"
        | "MediaCapabilities"
        | "Navigator" | "Plugin" | "PluginArray" | "MimeType" | "MimeTypeArray"
        | "MIDIAccess" | "MIDIPort" | "MIDIInput" | "MIDIOutput"
        | "MIDIInputMap" | "MIDIOutputMap" | "MIDIConnectionEvent" | "MIDIMessageEvent"
        | "MediaKeyMessageEvent" | "MediaKeySession" | "MediaKeyStatusMap"
        | "MediaKeySystemAccess" | "MediaKeys"
        | "ServiceWorker" | "ServiceWorkerContainer" | "ServiceWorkerRegistration"
        | "Serial" | "SerialPort" | "HID" | "HIDDevice" | "HIDInputReportEvent"
        | "USB" | "USBDevice" | "USBConnectionEvent"
        | "NDEFReader" | "NDEFMessage" | "NDEFRecord" | "NDEFReadingEvent"
        | "Keyboard" | "KeyboardLayoutMap" | "VirtualKeyboard" | "DevicePosture"
        | "WindowControlsOverlay" | "Scheduling"
        | "Presentation" | "PresentationRequest" | "PresentationAvailability"
        | "PresentationConnection" | "PresentationConnectionList" | "PresentationReceiver"
        | "PresentationConnectionAvailableEvent" | "PresentationConnectionCloseEvent"
        | "IdleDetector" | "EyeDropper"
        | "CloseWatcher"
        | "Navigation" | "NavigationHistoryEntry" | "NavigateEvent"
        | "NavigationDestination"
        | "NavigationCurrentEntryChangeEvent" | "NavigationTransition"
        | "NavigationActivation"
        | "LaunchQueue" | "LaunchParams"
        | "ViewTransition" | "ViewTransitionTypeSet"
        | "PageRevealEvent" | "PageSwapEvent"
        | "BarcodeDetector"
        | "Screen" | "ScreenOrientation" | "ScreenDetailed" | "ScreenDetails"
        | "PressureObserver" | "PressureRecord"
        | "FragmentDirective"
        | "Credential" | "PasswordCredential" | "FederatedCredential"
        | "CredentialsContainer"
        | "Gamepad" | "GamepadButton" | "GamepadEvent"
        | "DeviceOrientationEvent" | "DeviceMotionEvent"
        | "Sensor" | "SensorErrorEvent" | "Accelerometer" | "Gyroscope" | "Magnetometer"
        | "GravitySensor" | "LinearAccelerationSensor" | "OrientationSensor"
        | "AbsoluteOrientationSensor" | "RelativeOrientationSensor" | "AmbientLightSensor"
        | "CookieStore" | "CookieChangeEvent" | "Sanitizer"
        | "TrustedHTML" | "TrustedScript" | "TrustedScriptURL"
        | "TrustedTypePolicy" | "TrustedTypePolicyFactory"
        | "ReadableStream" | "ReadableStreamDefaultReader"
        | "ReadableStreamDefaultController"
        | "WritableStream" | "WritableStreamDefaultWriter"
        | "WritableStreamDefaultController" | "TransformStream"
        | "TransformStreamDefaultController"
        | "CountQueuingStrategy" | "ByteLengthQueuingStrategy"
        | "TextEncoderStream" | "TextDecoderStream"
        | "CompressionStream" | "DecompressionStream"
        | "IdleDeadline" | "FontFace" | "FontFaceSet"
        | "IDBFactory" | "IDBRequest" | "IDBOpenDBRequest" | "IDBDatabase"
        | "IDBTransaction" | "IDBObjectStore" | "IDBIndex" | "IDBCursor"
        | "IDBCursorWithValue" | "IDBVersionChangeEvent"
        | "SpeechRecognition" | "webkitSpeechRecognition"
        | "SpeechSynthesis" | "SpeechSynthesisUtterance" | "SpeechSynthesisVoice"
        | "SpeechSynthesisEvent" | "SpeechSynthesisErrorEvent"
        | "MediaStream"
        | "MediaStreamTrack" | "MediaDeviceInfo" => {
            format!(
                "w3cos_core::intrinsics::get_property(&w3cos_runtime::jsdom::window_value(), &w3cos_core::Value::string({name:?}))"
            )
        }
        "DOMException"
        | "DOMRect" | "DOMRectReadOnly" | "DOMRectList" | "DOMPoint" | "DOMPointReadOnly"
        | "DOMQuad"
        | "DOMMatrix" | "DOMMatrixReadOnly" | "Function"
        | "ShadowRoot" | "NodeFilter" | "NodeList" | "HTMLCollection" | "MediaQueryList"
        | "CSSStyleDeclaration" | "DOMParser"
        | "XMLSerializer" | "CSSStyleSheet" | "eval"
        | "escape" | "unescape" | "CSS" => {
            format!(
                "w3cos_core::intrinsics::get_property(&w3cos_runtime::jsdom::window_value(), &w3cos_core::Value::string({name:?}))"
            )
        }
        "encodeURI" | "encodeURIComponent" | "decodeURI" | "decodeURIComponent" => {
            format!(
                "w3cos_core::intrinsics::get_property(&w3cos_runtime::jsdom::window_value(), &w3cos_core::Value::string({name:?}))"
            )
        }
        // `Reflect` namespace (core `reflect_value`): `construct` routes
        // through the class runtime (Monaco's InstantiationService builds
        // every service through it; newTarget is ignored), `apply`/`get`/
        // `ownKeys`/... delegate to the Object builtins and intrinsics.
        "Reflect" => "w3cos_core::reflect_value()".to_string(),
        // Symbols use collision-resistant string sentinels in the compact
        // runtime. `Symbol.for(key)` must be stable because libraries use the
        // global registry for cross-module identity.
        "Symbol" => "w3cos_core::symbol_value()".to_string(),
        // Unimplemented builtin globals: harmless empty-object stubs keep
        // references total (`new X()` yields Undefined via construct on a
        // non-callable; `X.y` yields Undefined).
        // CommonJS/Node artifacts that appear in UMD-wrapped sources.
        // `process` is one host-backed object per page (env, argv, cwd, exit).
        "process" => "w3cos_core::process_value()".to_string(),
        // Native host functions for w3cos-node's fs/crypto glue.
        "__w3cos_node_host" => "w3cos_core::node_host::node_host_value()".to_string(),
        "require" | "module" | "exports" | "global" | "Buffer" | "__dirname"
        | "__filename"
        // AMD (`define`/`define.amd`) and Worker (`importScripts`) globals:
        // object stubs make `typeof define === "function"` guards take the
        // false branch (the correct non-AMD/non-Worker path).
        | "define" | "importScripts" => {
            "w3cos_core::Value::object(::std::collections::HashMap::new()) /* builtin stub */"
                .to_string()
        }
        _ => return None,
    };
    Some(expr)
}

/// Does any statement reference the given identifier (free or bound)? Used to
/// detect self-recursion in nested fn declarations.
///
/// Callers pass either a source spelling or the sanitized Rust ident
/// (`Ok` / `Ok_`). Compare both so a prelude escape still sees the recursive
/// reference.
fn stmts_reference_ident(stmts: &[Stmt], name: &str) -> bool {
    // `name` may already be the escaped Rust binding (`Ok` → `Ok_`).
    stmts_reference_matching(stmts, &|n| n == name || sanitize_ident(n) == name)
}

/// Does any statement reference any identifier in the set?
///
/// The set holds sanitized idents; source text still has the JS spelling.
fn stmts_reference_any_ident(stmts: &[Stmt], names: &HashSet<String>) -> bool {
    !names.is_empty()
        && stmts_reference_matching(stmts, &|n| {
            names.contains(n) || names.contains(&sanitize_ident(n))
        })
}

fn stmts_reference_matching(stmts: &[Stmt], matches: &dyn Fn(&str) -> bool) -> bool {
    stmts.iter().any(|s| stmt_references_ident(s, matches))
}

/// Collect every identifier name referenced in the statements (sanitized).
/// Used to restrict closure capture lists to names the body actually uses:
/// the coarse `known_values − params` set breaks inside nested Rust fn items
/// (which cannot capture) and wastes clones elsewhere.
fn stmts_referenced_names(stmts: &[Stmt]) -> HashSet<String> {
    let names = std::cell::RefCell::new(HashSet::new());
    stmts_reference_matching(stmts, &|name| {
        names.borrow_mut().insert(binding_rust_ident(name));
        false
    });
    names.into_inner()
}

/// The [`stmts_referenced_names`] equivalent for a single expression.
fn expr_referenced_names(expr: &Expr) -> HashSet<String> {
    let names = std::cell::RefCell::new(HashSet::new());
    let _ = expr_references_ident(expr, &|name| {
        names.borrow_mut().insert(binding_rust_ident(name));
        false
    });
    names.into_inner()
}

/// Capture list for a closure body: in-scope names the body references.
fn capture_names(
    known_values: &HashSet<String>,
    parameter_names: &HashSet<String>,
    referenced: &HashSet<String>,
) -> Vec<String> {
    let mut captures = known_values
        .difference(parameter_names)
        .filter(|name| referenced.contains(*name))
        .cloned()
        .collect::<Vec<_>>();
    captures.sort();
    captures
}

fn stmt_references_ident(stmt: &Stmt, matches: &dyn Fn(&str) -> bool) -> bool {
    match stmt {
        Stmt::Expr(s) => expr_references_ident(&s.expr, matches),
        Stmt::Return(s) => s
            .arg
            .as_deref()
            .is_some_and(|e| expr_references_ident(e, matches)),
        Stmt::Throw(s) => expr_references_ident(&s.arg, matches),
        Stmt::Decl(decl) => match decl {
            Decl::Var(var) => var.decls.iter().any(|d| {
                d.init
                    .as_deref()
                    .is_some_and(|e| expr_references_ident(e, matches))
            }),
            Decl::Fn(f) => f
                .function
                .body
                .as_ref()
                .is_some_and(|b| stmts_reference_matching(&b.stmts, matches)),
            Decl::Class(c) => class_references_ident(&c.class, matches),
            _ => false,
        },
        Stmt::Block(b) => stmts_reference_matching(&b.stmts, matches),
        Stmt::If(s) => {
            expr_references_ident(&s.test, matches)
                || stmt_references_ident(&s.cons, matches)
                || s.alt
                    .as_deref()
                    .is_some_and(|a| stmt_references_ident(a, matches))
        }
        Stmt::For(s) => {
            s.init.as_ref().is_some_and(|init| match init {
                VarDeclOrExpr::VarDecl(decl) => decl.decls.iter().any(|d| {
                    d.init
                        .as_deref()
                        .is_some_and(|e| expr_references_ident(e, matches))
                }),
                VarDeclOrExpr::Expr(expr) => expr_references_ident(expr, matches),
            }) || s
                .test
                .as_deref()
                .is_some_and(|e| expr_references_ident(e, matches))
                || s.update
                    .as_deref()
                    .is_some_and(|e| expr_references_ident(e, matches))
                || stmt_references_ident(&s.body, matches)
        }
        Stmt::While(s) => {
            expr_references_ident(&s.test, matches) || stmt_references_ident(&s.body, matches)
        }
        Stmt::DoWhile(s) => {
            stmt_references_ident(&s.body, matches) || expr_references_ident(&s.test, matches)
        }
        Stmt::ForIn(s) => {
            expr_references_ident(&s.right, matches) || stmt_references_ident(&s.body, matches)
        }
        Stmt::ForOf(s) => {
            expr_references_ident(&s.right, matches) || stmt_references_ident(&s.body, matches)
        }
        Stmt::Switch(s) => {
            expr_references_ident(&s.discriminant, matches)
                || s.cases.iter().any(|case| {
                    case.test
                        .as_deref()
                        .is_some_and(|e| expr_references_ident(e, matches))
                        || stmts_reference_matching(&case.cons, matches)
                })
        }
        Stmt::Try(s) => {
            stmts_reference_matching(&s.block.stmts, matches)
                || s.handler
                    .as_ref()
                    .is_some_and(|h| stmts_reference_matching(&h.body.stmts, matches))
                || s.finalizer
                    .as_ref()
                    .is_some_and(|f| stmts_reference_matching(&f.stmts, matches))
        }
        Stmt::Labeled(s) => stmt_references_ident(&s.body, matches),
        _ => false,
    }
}

fn class_references_ident(class: &Class, matches: &dyn Fn(&str) -> bool) -> bool {
    class.body.iter().any(|member| match member {
        ClassMember::Constructor(c) => c
            .body
            .as_ref()
            .is_some_and(|b| stmts_reference_matching(&b.stmts, matches)),
        ClassMember::Method(m) => m
            .function
            .body
            .as_ref()
            .is_some_and(|b| stmts_reference_matching(&b.stmts, matches)),
        ClassMember::PrivateMethod(m) => m
            .function
            .body
            .as_ref()
            .is_some_and(|b| stmts_reference_matching(&b.stmts, matches)),
        ClassMember::ClassProp(p) => p
            .value
            .as_deref()
            .is_some_and(|e| expr_references_ident(e, matches)),
        ClassMember::PrivateProp(p) => p
            .value
            .as_deref()
            .is_some_and(|e| expr_references_ident(e, matches)),
        ClassMember::StaticBlock(b) => stmts_reference_matching(&b.body.stmts, matches),
        _ => false,
    })
}

fn expr_references_ident(expr: &Expr, matches: &dyn Fn(&str) -> bool) -> bool {
    match expr {
        Expr::Ident(ident) => matches(&ident.sym),
        Expr::Call(call) => {
            call.args
                .iter()
                .any(|arg| expr_references_ident(&arg.expr, matches))
                || matches!(&call.callee, Callee::Expr(callee) if expr_references_ident(callee, matches))
        }
        Expr::New(new_expr) => {
            expr_references_ident(&new_expr.callee, matches)
                || new_expr.args.as_ref().is_some_and(|args| {
                    args.iter()
                        .any(|arg| expr_references_ident(&arg.expr, matches))
                })
        }
        Expr::Member(member) => {
            expr_references_ident(&member.obj, matches)
                || match &member.prop {
                    MemberProp::Computed(computed) => {
                        expr_references_ident(&computed.expr, matches)
                    }
                    _ => false,
                }
        }
        Expr::Bin(bin) => {
            expr_references_ident(&bin.left, matches) || expr_references_ident(&bin.right, matches)
        }
        Expr::Unary(unary) => expr_references_ident(&unary.arg, matches),
        Expr::Update(update) => expr_references_ident(&update.arg, matches),
        Expr::Assign(assign) => {
            expr_references_ident(&assign.right, matches)
                || match &assign.left {
                    AssignTarget::Simple(SimpleAssignTarget::Ident(ident)) => {
                        matches(&ident.id.sym)
                    }
                    AssignTarget::Simple(SimpleAssignTarget::Member(member)) => {
                        expr_references_ident(&member.obj, matches)
                            || match &member.prop {
                                MemberProp::Computed(computed) => {
                                    expr_references_ident(&computed.expr, matches)
                                }
                                _ => false,
                            }
                    }
                    _ => false,
                }
        }
        Expr::Cond(cond) => {
            expr_references_ident(&cond.test, matches)
                || expr_references_ident(&cond.cons, matches)
                || expr_references_ident(&cond.alt, matches)
        }
        Expr::Paren(paren) => expr_references_ident(&paren.expr, matches),
        Expr::Seq(seq) => seq.exprs.iter().any(|e| expr_references_ident(e, matches)),
        Expr::Tpl(tpl) => tpl.exprs.iter().any(|e| expr_references_ident(e, matches)),
        Expr::Arrow(arrow) => match arrow.body.as_ref() {
            BlockStmtOrExpr::BlockStmt(block) => stmts_reference_matching(&block.stmts, matches),
            BlockStmtOrExpr::Expr(expr) => expr_references_ident(expr, matches),
        },
        Expr::Fn(f) => f
            .function
            .body
            .as_ref()
            .is_some_and(|b| stmts_reference_matching(&b.stmts, matches)),
        Expr::Object(obj) => obj.props.iter().any(|prop| match prop {
            PropOrSpread::Spread(spread) => expr_references_ident(&spread.expr, matches),
            PropOrSpread::Prop(prop) => match prop.as_ref() {
                Prop::KeyValue(kv) => expr_references_ident(&kv.value, matches),
                Prop::Shorthand(ident) => matches(&ident.sym),
                Prop::Method(method) => method
                    .function
                    .body
                    .as_ref()
                    .is_some_and(|b| stmts_reference_matching(&b.stmts, matches)),
                Prop::Getter(getter) => getter
                    .body
                    .as_ref()
                    .is_some_and(|b| stmts_reference_matching(&b.stmts, matches)),
                Prop::Setter(setter) => setter
                    .body
                    .as_ref()
                    .is_some_and(|b| stmts_reference_matching(&b.stmts, matches)),
                _ => false,
            },
        }),
        Expr::Array(arr) => arr
            .elems
            .iter()
            .flatten()
            .any(|elem| expr_references_ident(&elem.expr, matches)),
        Expr::OptChain(opt) => match opt.base.as_ref() {
            OptChainBase::Member(member) => {
                expr_references_ident(&member.obj, matches)
                    || match &member.prop {
                        MemberProp::Computed(computed) => {
                            expr_references_ident(&computed.expr, matches)
                        }
                        _ => false,
                    }
            }
            OptChainBase::Call(call) => {
                expr_references_ident(&call.callee, matches)
                    || call
                        .args
                        .iter()
                        .any(|arg| expr_references_ident(&arg.expr, matches))
            }
        },
        Expr::TaggedTpl(tagged) => {
            expr_references_ident(&tagged.tag, matches)
                || tagged
                    .tpl
                    .exprs
                    .iter()
                    .any(|e| expr_references_ident(e, matches))
        }
        Expr::Class(class_expr) => class_references_ident(&class_expr.class, matches),
        Expr::Await(await_expr) => expr_references_ident(&await_expr.arg, matches),
        Expr::Yield(yield_expr) => yield_expr
            .arg
            .as_deref()
            .is_some_and(|e| expr_references_ident(e, matches)),
        _ => false,
    }
}

/// Whether `!expr` can test `expr` as a native bool (see `lower_truthy`):
/// the operand is itself a logical operator or another `!`, so lowering it
/// as a Value would materialize an intermediate that is only tested.
fn is_truthiness_only_operand(expr: &Expr) -> bool {
    match expr {
        Expr::Paren(paren) => is_truthiness_only_operand(&paren.expr),
        Expr::Bin(bin) => matches!(
            bin.op,
            BinaryOp::LogicalAnd | BinaryOp::LogicalOr | BinaryOp::NullishCoalescing
        ),
        Expr::Unary(unary) => unary.op == UnaryOp::Bang,
        _ => false,
    }
}

fn lower_bin_op(op: BinaryOp) -> &'static str {
    match op {
        BinaryOp::Add => "+",
        BinaryOp::Sub => "-",
        BinaryOp::Mul => "*",
        BinaryOp::Div => "/",
        BinaryOp::Mod => "%",
        BinaryOp::EqEq | BinaryOp::EqEqEq => "==",
        BinaryOp::NotEq | BinaryOp::NotEqEq => "!=",
        BinaryOp::Lt => "<",
        BinaryOp::LtEq => "<=",
        BinaryOp::Gt => ">",
        BinaryOp::GtEq => ">=",
        BinaryOp::LogicalAnd => "&&",
        BinaryOp::LogicalOr => "||",
        BinaryOp::BitAnd => "&",
        BinaryOp::BitOr => "|",
        BinaryOp::BitXor => "^",
        BinaryOp::LShift => "<<",
        BinaryOp::RShift => ">>",
        BinaryOp::ZeroFillRShift => ">>",
        // Lowered structurally (`Option::unwrap_or_else`) by the caller.
        BinaryOp::NullishCoalescing => "/* ?? */",
        BinaryOp::Exp => "/* ** */",
        BinaryOp::In => "/* in */==",
        BinaryOp::InstanceOf => "/* instanceof */==",
    }
}

fn lower_dynamic_bin_op(op: BinaryOp, left: &str, right: &str) -> String {
    match op {
        BinaryOp::Add => format!("w3cos_core::intrinsics::add(&{left}, &{right})"),
        BinaryOp::Sub => format!("w3cos_core::intrinsics::subtract(&{left}, &{right})"),
        BinaryOp::Mul => format!("w3cos_core::intrinsics::multiply(&{left}, &{right})"),
        BinaryOp::Div => format!("w3cos_core::intrinsics::divide(&{left}, &{right})"),
        BinaryOp::Mod => format!("w3cos_core::intrinsics::remainder(&{left}, &{right})"),
        BinaryOp::Exp => format!("w3cos_core::intrinsics::exponentiate(&{left}, &{right})"),
        BinaryOp::EqEqEq => {
            format!("w3cos_core::intrinsics::strict_equal(&{left}, &{right})")
        }
        BinaryOp::NotEqEq => format!(
            "w3cos_core::intrinsics::logical_not(&w3cos_core::intrinsics::strict_equal(&{left}, &{right}))"
        ),
        BinaryOp::EqEq => {
            format!("w3cos_core::intrinsics::abstract_equal(&{left}, &{right})")
        }
        BinaryOp::NotEq => format!(
            "w3cos_core::intrinsics::logical_not(&w3cos_core::intrinsics::abstract_equal(&{left}, &{right}))"
        ),
        BinaryOp::Lt => format!("w3cos_core::intrinsics::less_than(&{left}, &{right})"),
        BinaryOp::LtEq => {
            format!("w3cos_core::intrinsics::less_than_or_equal(&{left}, &{right})")
        }
        BinaryOp::Gt => format!("w3cos_core::intrinsics::greater_than(&{left}, &{right})"),
        BinaryOp::GtEq => {
            format!("w3cos_core::intrinsics::greater_than_or_equal(&{left}, &{right})")
        }
        BinaryOp::LogicalAnd => {
            // Bind the left operand once: emitting its text twice (as a naive
            // `if l { r } else { l }` does) doubles per `&&` in a chain and
            // blows up exponentially on real-world condition chains.
            format!("{{ let __l = {left}; if __l.to_bool() {{ {right} }} else {{ __l }} }}")
        }
        BinaryOp::LogicalOr => {
            format!("{{ let __l = {left}; if __l.to_bool() {{ __l }} else {{ {right} }} }}")
        }
        BinaryOp::NullishCoalescing => {
            format!("{{ let __l = {left}; if __l.is_nullish() {{ {right} }} else {{ __l }} }}")
        }
        BinaryOp::BitAnd => format!("w3cos_core::intrinsics::bitwise_and(&{left}, &{right})"),
        BinaryOp::BitOr => format!("w3cos_core::intrinsics::bitwise_or(&{left}, &{right})"),
        BinaryOp::BitXor => format!("w3cos_core::intrinsics::bitwise_xor(&{left}, &{right})"),
        BinaryOp::LShift => format!("w3cos_core::intrinsics::left_shift(&{left}, &{right})"),
        BinaryOp::RShift => {
            format!("w3cos_core::intrinsics::signed_right_shift(&{left}, &{right})")
        }
        BinaryOp::ZeroFillRShift => {
            format!("w3cos_core::intrinsics::unsigned_right_shift(&{left}, &{right})")
        }
        BinaryOp::In => format!("w3cos_core::intrinsics::in_operator(&{left}, &{right})"),
        BinaryOp::InstanceOf => {
            format!("w3cos_core::intrinsics::instance_of(&{left}, &{right})")
        }
    }
}

fn lower_unary_op(op: UnaryOp) -> &'static str {
    match op {
        UnaryOp::Minus => "-",
        UnaryOp::Plus => "",
        UnaryOp::Bang => "!",
        UnaryOp::Tilde => "!",
        UnaryOp::TypeOf => "/* typeof */",
        UnaryOp::Void => "/* void */",
        UnaryOp::Delete => "/* delete */",
    }
}

fn expr_kind_name(expr: &Expr) -> &'static str {
    match expr {
        Expr::Fn(_) => "fn_expr",
        Expr::Class(_) => "class_expr",
        Expr::Yield(_) => "yield",
        Expr::Await(_) => "await",
        Expr::Seq(_) => "seq",
        Expr::TaggedTpl(_) => "tagged_tpl",
        Expr::OptChain(_) => "opt_chain",
        _ => "unknown_expr",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wtf8_debug_surrogates_use_the_internal_single_unit_encoding() {
        let decoded = decode_wtf8_debug_surrogates("left\\u{D83C}right\\u{DF20}");
        assert_eq!(
            w3cos_core::js_string_utf16_units(&decoded),
            [
                b'l' as u16,
                b'e' as u16,
                b'f' as u16,
                b't' as u16,
                0xd83c,
                b'r' as u16,
                b'i' as u16,
                b'g' as u16,
                b'h' as u16,
                b't' as u16,
                0xdf20,
            ]
        );
    }
    use swc_common::{FileName, SourceMap, sync::Lrc};
    use swc_ecma_parser::{Parser, StringInput, Syntax, TsSyntax, lexer::Lexer};

    fn parse_stmts(code: &str) -> Vec<Stmt> {
        let cm: Lrc<SourceMap> = Default::default();
        let fm = cm.new_source_file(Lrc::new(FileName::Anon), code.to_string());
        let lexer = Lexer::new(
            Syntax::Typescript(TsSyntax::default()),
            Default::default(),
            StringInput::from(&*fm),
            None,
        );
        let mut parser = Parser::new_from(lexer);
        let module = parser.parse_module().expect("parse failed");
        module
            .body
            .into_iter()
            .filter_map(|item| match item {
                ModuleItem::Stmt(s) => Some(s),
                _ => None,
            })
            .collect()
    }

    fn parse_tsx_stmts(code: &str) -> Vec<Stmt> {
        let cm: Lrc<SourceMap> = Default::default();
        let fm = cm.new_source_file(Lrc::new(FileName::Anon), code.to_string());
        let lexer = Lexer::new(
            Syntax::Typescript(TsSyntax {
                tsx: true,
                ..Default::default()
            }),
            Default::default(),
            StringInput::from(&*fm),
            None,
        );
        let mut parser = Parser::new_from(lexer);
        let module = parser.parse_module().expect("parse failed");
        module
            .body
            .into_iter()
            .filter_map(|item| match item {
                ModuleItem::Stmt(statement) => Some(statement),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn lowers_standard_tsx_elements_to_generic_values() {
        let statements = parse_tsx_stmts(
            r#"const view = <List rowCount={1000} {...props}><span onClick={open}>你好</span></List>;"#,
        );
        let mut context = LowerCtx::new_dynamic(vec![]);
        let code = context.lower_stmts(&statements);

        assert!(
            code.contains("js_object! { \"type\"") && code.contains("\"props\""),
            "tsx value: {code}"
        );
        assert!(
            code.contains("Value::from(\"span\")"),
            "intrinsic tag: {code}"
        );
        assert!(code.contains("rowCount"), "component prop: {code}");
        assert!(code.contains("object_from_parts"), "spread props: {code}");
        assert!(code.contains("你好"), "text child: {code}");
    }

    #[test]
    fn erases_typescript_expression_wrappers() {
        let statements = parse_stmts(
            "const a = value as string; const b = value!; const c = value satisfies string;",
        );
        let mut context = LowerCtx::new_dynamic(vec![]);
        let code = context.lower_stmts(&statements);

        assert!(
            !code.contains("unknown_expr"),
            "typescript wrappers: {code}"
        );
        assert!(code.matches("value").count() >= 3, "wrapped values: {code}");
    }

    #[test]
    fn lowers_import_meta_env_to_native_build_metadata() {
        let statements = parse_stmts("const dev = import.meta.env.DEV;");
        let mut context = LowerCtx::new_dynamic(vec![]);
        let code = context.lower_stmts(&statements);

        assert!(code.contains("\"env\""), "import.meta env object: {code}");
        assert!(code.contains("\"DEV\" => false"), "native DEV flag: {code}");
        assert!(
            !code.contains("unknown_expr"),
            "import.meta lowering: {code}"
        );
    }

    #[test]
    fn lowers_dynamic_array_spread_by_flattening_iterables() {
        let statements = parse_stmts("const result = [first, ...rest, last];");
        let mut context = LowerCtx::new_dynamic(vec![]);
        let code = context.lower_stmts(&statements);

        assert!(
            code.contains("__w3cos_array_items.push(")
                && code.contains("Value::string(\"first\")")
                && code.contains("__w3cos_array_items.extend((")
                && code.contains("Value::string(\"rest\")")
                && code.contains("Value::string(\"last\")"),
            "leading/spread/trailing items: {code}"
        );
        assert!(
            code.contains("Value::array(__w3cos_array_items)"),
            "dynamic array result: {code}"
        );
    }

    #[test]
    fn lowers_dynamic_call_spread_by_flattening_arguments() {
        let statements =
            parse_stmts("const invoke = (fn, accessor, args) => fn(accessor, ...args);");
        let mut context = LowerCtx::new_dynamic(vec![]);
        let code = context.lower_stmts(&statements);

        assert!(
            code.contains("__w3cos_call_args.push(accessor.clone().clone())"),
            "leading argument: {code}"
        );
        assert!(
            code.contains("__w3cos_call_args.extend((args.clone()).iter())"),
            "spread arguments: {code}"
        );
        assert!(
            code.contains("w3cos_core::intrinsics::call(&fn_.clone()"),
            "dynamic function call: {code}"
        );
    }

    #[test]
    fn lowers_variable_declarations() {
        let stmts = parse_stmts("const x = 42; let y = \"hello\";");
        let mut ctx = LowerCtx::new(vec![]);
        let code = ctx.lower_stmts(&stmts);
        assert!(code.contains("let x = 42"), "const → let: {code}");
        assert!(
            code.contains("let mut y = \"hello\""),
            "let → let mut: {code}"
        );
    }

    #[test]
    fn lowers_new_expr_to_struct_new() {
        let stmts = parse_stmts("const v = new EditorView({});");
        let renames = vec![("EditorView".to_string(), "m1_EditorView".to_string())];
        let mut ctx = LowerCtx::new(renames);
        let code = ctx.lower_stmts(&stmts);
        assert!(
            code.contains("m1_EditorView::new("),
            "new X() → X::new(): {code}"
        );
    }

    #[test]
    fn lowers_method_calls() {
        let stmts = parse_stmts("state.create({doc: \"hi\"});");
        let mut ctx = LowerCtx::new(vec![]);
        let code = ctx.lower_stmts(&stmts);
        assert!(code.contains("state.create("), "method call: {code}");
        assert!(
            code.contains("w3cos_core::js_object! { \"doc\" => \"hi\" }"),
            "object arg: {code}"
        );
    }

    #[test]
    fn lowers_object_literals_to_dynamic_js_values() {
        let stmts = parse_stmts("const props = { rowCount: 1000, 'aria-label': \"rows\" };");
        let mut ctx = LowerCtx::new(vec![]);
        let code = ctx.lower_stmts(&stmts);
        assert!(
            code.contains("\"rowCount\" => 1000"),
            "identifier key: {code}"
        );
        assert!(
            code.contains("\"aria-label\" => \"rows\""),
            "string key: {code}"
        );
    }

    #[test]
    fn dynamic_lowering_binds_local_destructuring_patterns() {
        let stmts = parse_stmts(
            "const [value, setValue] = state; const {height: h, width = 10, ...rest} = size;",
        );
        let mut ctx = LowerCtx::new_dynamic(vec![]);
        let code = ctx.lower_stmts(&stmts);
        assert!(
            code.contains("let mut value = w3cos_core::intrinsics::get_property(&__binding0")
                && code.contains("Value::string(\"0\")")
                && code.contains("Value::string(\"1\")"),
            "array destructuring: {code}"
        );
        assert!(
            code.contains("let mut h = w3cos_core::intrinsics::get_property(&__binding1")
                && code.contains("Value::string(\"height\")")
                && code.contains("Value::string(\"width\")"),
            "object destructuring: {code}"
        );
        assert!(
            code.contains(
                "let mut rest = w3cos_core::intrinsics::object_rest(&__binding1, &[\"height\", \"width\"]);"
            ),
            "object rest must exclude prior bindings: {code}"
        );
    }

    #[test]
    fn dynamic_lowering_wraps_arrow_functions_and_member_assignment() {
        let stmts = parse_stmts(
            "const update = ({current}, value) => { current.value = value; return current?.value; };",
        );
        let mut ctx = LowerCtx::new_dynamic(vec![]);
        let code = ctx.lower_stmts(&stmts);
        assert!(
            code.contains("Value::function(move |_this, __args|")
                && code.contains(
                    "let mut current = w3cos_core::intrinsics::get_property(&__args.get(0)"
                )
                && code.contains("w3cos_core::intrinsics::set_property(")
                && code.contains("Value::string(\"value\")")
                && code.contains("is_nullish()"),
            "dynamic closure lowering: {code}"
        );
    }

    #[test]
    fn dynamic_member_access_checks_nullish_receivers_but_optional_chain_does_not() {
        let stmts = parse_stmts("const direct = value.next; const optional = value?.next;");
        let mut ctx = LowerCtx::new_dynamic(vec![]);
        let code = ctx.lower_stmts(&stmts);

        assert!(
            code.contains("w3cos_core::intrinsics::get_property_checked(")
                && code.contains("Value::string(\"next\")"),
            "direct member access must preserve JavaScript TypeError semantics: {code}"
        );
        assert!(
            code.contains(".is_nullish()")
                && code.contains("w3cos_core::intrinsics::get_property("),
            "optional chaining must keep its explicit nullish guard: {code}"
        );
        assert_eq!(
            code.matches("get_property_checked").count(),
            1,
            "optional chaining must not use the throwing GetValue helper: {code}"
        );
    }

    #[test]
    fn object_facade_exposes_standard_has_own_property() {
        let stmts = parse_stmts(
            "const hasOwnProperty = Object.prototype.hasOwnProperty; hasOwnProperty.call(value, 'key');",
        );
        let mut ctx = LowerCtx::new_dynamic(vec![]);
        let code = ctx.lower_stmts(&stmts);

        assert!(
            code.contains("w3cos_core::object_value()")
                && code.contains("Value::string(\"prototype\")")
                && code.contains("Value::string(\"hasOwnProperty\")")
                && code.contains("w3cos_core::intrinsics::call_method(")
                && code.contains("Value::string(\"call\")"),
            "Object.prototype.hasOwnProperty must remain extractable: {code}"
        );
    }

    #[test]
    fn math_is_lowered_as_a_first_class_standard_builtin() {
        let stmts = parse_stmts("const clz32 = Math.clz32; clz32(32);");
        let mut ctx = LowerCtx::new_dynamic(vec![]);
        let code = ctx.lower_stmts(&stmts);

        assert!(
            code.contains(
                "w3cos_core::intrinsics::get_property_checked(&w3cos_core::math_value(), &w3cos_core::Value::string(\"clz32\"))"
            ),
            "extracted Math methods must use the standard builtin facade: {code}"
        );
    }

    #[test]
    fn dynamic_closures_capture_only_referenced_values() {
        let stmts =
            parse_stmts("const used = 1; const unused = 2; const callback = () => used + 1;");
        let mut ctx = LowerCtx::new_dynamic(vec![]);
        let code = ctx.lower_stmts(&stmts);

        assert!(
            code.contains("let mut used = used.clone();"),
            "referenced capture missing: {code}"
        );
        assert!(
            !code.contains("let mut unused = unused.clone();"),
            "unreferenced capture retained: {code}"
        );
    }

    #[test]
    fn dynamic_jsx_callbacks_clone_nested_captures() {
        let stmts = parse_tsx_stmts(
            "const columns = []; const ctx = {}; const view = () => <div>{columns.map((column) => <span>{ctx[column]}</span>)}</div>;",
        );
        let mut ctx = LowerCtx::new_dynamic(vec![]);
        let code = ctx.lower_stmts(&stmts);

        assert!(
            code.matches("let mut columns = columns.clone();").count() >= 1,
            "outer JSX callback must retain columns: {code}"
        );
        assert!(
            code.contains("let mut ctx = ctx.clone();")
                && code.contains("w3cos_core::intrinsics::get_property_checked(&ctx.clone()"),
            "nested JSX callback must clone ctx before use: {code}"
        );
    }

    #[test]
    fn dynamic_lowering_exposes_resize_observer_as_a_constructor() {
        let stmts = parse_stmts("const supported = typeof ResizeObserver < \"u\";");
        let mut ctx = LowerCtx::new_dynamic(vec![]);
        let code = ctx.lower_stmts(&stmts);
        assert!(
            code.contains("Value::from(\"function\")"),
            "ResizeObserver typeof: {code}"
        );
        assert!(
            !code.contains("type_of(&ResizeObserver)"),
            "must not expose the placeholder value: {code}"
        );
    }

    #[test]
    fn dynamic_lowering_identifies_native_runtime_as_a_window_host() {
        let stmts =
            parse_stmts("const effect = typeof window < \"u\" ? useLayoutEffect : useEffect;");
        let mut ctx = LowerCtx::new_dynamic(vec![]);
        let code = ctx.lower_stmts(&stmts);
        assert!(
            code.contains("Value::from(\"object\")"),
            "window typeof: {code}"
        );
        assert!(
            !code.contains("type_of(&window)"),
            "must not lower the native window host as an unresolved value: {code}"
        );
    }

    #[test]
    fn dynamic_lowering_reads_optional_browser_globals_from_window() {
        let stmts = parse_stmts(
            "typeof navigation; typeof reportError; typeof setImmediate; typeof MessageChannel; typeof optionalPackageHook;",
        );
        let mut ctx = LowerCtx::new_dynamic(vec![]);
        let code = ctx.lower_stmts(&stmts);

        for name in [
            "navigation",
            "reportError",
            "setImmediate",
            "MessageChannel",
            "optionalPackageHook",
        ] {
            assert!(
                code.contains(&format!("Value::string({name:?})"))
                    && code.contains("w3cos_runtime::jsdom::window_value()"),
                "optional global {name}: {code}"
            );
        }
    }

    #[test]
    fn lowers_if_else() {
        let stmts = parse_stmts("if (x > 0) { return x; } else { return 0; }");
        let mut ctx = LowerCtx::new(vec![]);
        let code = ctx.lower_stmts(&stmts);
        assert!(code.contains("if x > 0"), "if condition: {code}");
        assert!(code.contains("return x"), "then branch: {code}");
        assert!(code.contains("else"), "else branch: {code}");
        assert!(code.contains("return 0"), "else body: {code}");
    }

    #[test]
    fn lowers_for_loop() {
        let stmts = parse_stmts("for (let i = 0; i < 10; i++) { console.log(i); }");
        let mut ctx = LowerCtx::new(vec![]);
        let code = ctx.lower_stmts(&stmts);
        assert!(code.contains("loop"), "for → loop: {code}");
        assert!(code.contains("break"), "break condition: {code}");
        // init should appear before loop, not inside a comment
        assert!(
            code.contains("let mut i = 0;"),
            "init declared before loop: {code}"
        );
        // no double semicolons
        assert!(!code.contains(";;"), "no double semicolons: {code}");
        // update should appear
        assert!(code.contains("i += 1"), "update increment: {code}");
    }

    #[test]
    fn dynamic_lowering_preserves_bitwise_not() {
        let stmts = parse_stmts("const available = pending & ~suspended;");
        let mut ctx = LowerCtx::new_dynamic(vec![]);
        let code = ctx.lower_stmts(&stmts);
        assert!(
            code.contains("w3cos_core::intrinsics::bitwise_not(")
                && code.contains("Value::string(\"suspended\")"),
            "bitwise not must not degrade to the operand: {code}"
        );
    }

    #[test]
    fn dynamic_lowering_preserves_switch_fallthrough() {
        let stmts = parse_stmts(
            "switch (tag) { case 7: case 8: bubble(); return null; case 9: stop(); break; default: fail(); }",
        );
        let mut ctx = LowerCtx::new_dynamic(vec![]);
        let code = ctx.lower_stmts(&stmts);

        assert!(
            code.contains("if __case0 >= 0 && __case0 <= 0")
                && code.contains("if __case0 >= 0 && __case0 <= 1"),
            "case bodies execute from the selected case onward: {code}"
        );
        assert!(
            !code.contains("strict_eq(&w3cos_core::Value::Number(7.0)) {\n\n")
                || !code.contains("break '__sw0;"),
            "an empty case must not implicitly break the switch: {code}"
        );
    }

    #[test]
    fn dynamic_lowering_preserves_shorthand_property_key() {
        let stmts = parse_stmts("const type = 'main'; const element = { type };");
        let mut ctx = LowerCtx::new_dynamic(vec![]);
        let code = ctx.lower_stmts(&stmts);

        assert!(
            code.contains("\"type\" => type_.clone()"),
            "the JavaScript key stays `type` while only the Rust binding is escaped: {code}"
        );
        assert!(!code.contains("\"type_\" =>"), "escaped key leaked: {code}");
    }

    #[test]
    fn dynamic_lowering_selects_middle_default_only_when_no_case_matches() {
        let stmts = parse_stmts(
            "switch (value) { case 1: one(); break; default: fallback(); case 2: two(); }",
        );
        let mut ctx = LowerCtx::new_dynamic(vec![]);
        let code = ctx.lower_stmts(&stmts);

        assert!(
            code.contains("if __case0 < 0 { __case0 = 1; }") && code.contains("__case0 <= 2"),
            "default selection still falls through to following cases: {code}"
        );
    }

    #[test]
    fn lowers_arrow_function() {
        let stmts = parse_stmts("const fn1 = (a, b) => a + b;");
        let mut ctx = LowerCtx::new(vec![]);
        let code = ctx.lower_stmts(&stmts);
        assert!(code.contains("|a, b|"), "arrow params: {code}");
        assert!(code.contains("a + b"), "arrow body: {code}");
    }

    #[test]
    fn lowers_try_catch() {
        let stmts = parse_stmts("try { doThing(); } catch (e) { handle(e); }");
        let mut ctx = LowerCtx::new(vec![]);
        let code = ctx.lower_stmts(&stmts);
        assert!(code.contains("// try"), "try block marker: {code}");
        assert!(code.contains("doThing("), "try body: {code}");
        assert!(code.contains("// catch (e)"), "catch marker: {code}");
        assert!(code.contains("handle(e)"), "catch body: {code}");
    }

    #[test]
    fn lowers_throw() {
        let stmts = parse_stmts("throw new Error(\"boom\");");
        let mut ctx = LowerCtx::new(vec![]);
        let code = ctx.lower_stmts(&stmts);
        assert!(code.contains("panic!("), "throw → panic!: {code}");
    }

    #[test]
    fn dynamic_lowering_throw_panics_with_value_payload() {
        let stmts = parse_stmts(r#"throw { code: 42 };"#);
        let mut ctx = LowerCtx::new_dynamic(vec![]);
        let code = ctx.lower_stmts(&stmts);
        assert!(
            code.contains("w3cos_core::throw_value("),
            "dynamic throw → throw_value: {code}"
        );
    }

    #[test]
    fn dynamic_lowering_try_catch_finally_shape() {
        let stmts = parse_stmts("try { risky(); } catch (e) { report(e); } finally { cleanup(); }");
        let mut ctx = LowerCtx::new_dynamic(vec![]);
        let code = ctx.lower_stmts(&stmts);

        assert!(
            code.contains("enum __Flow0 { Done, Return(w3cos_core::Value), Break(&'static str), Continue(&'static str), Throw(std::boxed::Box<dyn std::any::Any + Send>) }"),
            "flow enum: {code}"
        );
        assert!(
            code.contains("let __caught0 = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| -> __Flow0 {"),
            "try body wrapped in catch_unwind: {code}"
        );
        assert!(
            code.contains("__payload0.downcast_ref::<w3cos_core::PanicValue>()"),
            "payload downcast to thrown value: {code}"
        );
        assert!(
            code.contains("__payload0.downcast_ref::<&'static str>()")
                && code.contains("__payload0.downcast_ref::<String>()"),
            "string payload fallbacks: {code}"
        );
        assert!(code.contains("let mut e = {"), "catch param bound: {code}");
        assert!(
            code.contains("let __caught2_0") || code.contains("__caught2"),
            "catch body itself guarded (catch throwing still runs finally): {code}"
        );
        // finally body appears after the flow closure, before the epilogue.
        let finally_pos = code.find("cleanup").expect("finally body present");
        let closure_pos = code.find("})();").expect("flow closure ends");
        let epilogue_pos = code.find("std::panic::resume_unwind(p)").expect("rethrow");
        assert!(
            closure_pos < finally_pos && finally_pos < epilogue_pos,
            "finally runs after try/catch, before propagation: {code}"
        );
    }

    #[test]
    fn dynamic_lowering_try_finally_without_catch_rethrows() {
        let stmts = parse_stmts("try { risky(); } finally { cleanup(); }");
        let mut ctx = LowerCtx::new_dynamic(vec![]);
        let code = ctx.lower_stmts(&stmts);
        assert!(
            code.contains("__Flow0::Throw(__payload0)"),
            "no catch → payload deferred until after finally: {code}"
        );
        assert!(
            code.contains("std::panic::resume_unwind(p)"),
            "finally without catch resumes the panic: {code}"
        );
    }

    #[test]
    fn dynamic_lowering_propagates_loop_control_through_try_finally() {
        let stmts = parse_stmts(
            "outer: while (ready) { try { if (done) break outer; continue; } finally { cleanup(); } }",
        );
        let mut ctx = LowerCtx::new_dynamic(vec![]);
        let code = ctx.lower_stmts(&stmts);

        assert!(
            code.contains("return __Flow") && code.contains("::Break(\"outer\")"),
            "labeled break becomes a flow value: {code}"
        );
        assert!(
            code.contains("::Continue(\"\")"),
            "continue becomes a flow value: {code}"
        );
        assert!(
            code.contains("break '__js_outer") && code.contains("continue '__js_outer"),
            "flow epilogue targets the enclosing loop: {code}"
        );
    }

    #[test]
    fn dynamic_lowering_consumes_nested_try_break_at_inner_label() {
        let stmts = parse_stmts(
            "try { outer: { try { inner: { break inner; } break outer; } finally { cleanup(); } unreachable(); } } finally { finish(); }",
        );
        let mut ctx = LowerCtx::new_dynamic(vec![]);
        let code = ctx.lower_stmts(&stmts);

        assert!(
            code.contains("\"outer\" => break '__js_outer"),
            "a label declared inside an outer try must consume a break propagated by an inner try: {code}"
        );
        assert!(
            !code.contains("__Flow0::Break(label) => { return"),
            "the inner label must be resolved before flow escapes the labeled block: {code}"
        );
    }

    #[test]
    fn dynamic_lowering_return_inside_try_wraps_flow_and_finally_runs() {
        let stmts = parse_stmts("function f() { try { return 1; } finally { mark(); } }");
        let mut ctx = LowerCtx::new_dynamic(vec![]);
        let code = ctx.lower_stmts(&stmts);
        assert!(
            code.contains("return __Flow0::Return("),
            "return inside try wraps into the flow enum: {code}"
        );
        assert!(
            code.contains("__Flow0::Return(v) => { return v; }"),
            "epilogue propagates the early return after finally: {code}"
        );
    }

    #[test]
    fn dynamic_lowering_nested_try_propagates_to_outer_flow() {
        let stmts = parse_stmts(
            "function f() { try { try { return 1; } catch (e) { return 2; } } finally { mark(); } }",
        );
        let mut ctx = LowerCtx::new_dynamic(vec![]);
        let code = ctx.lower_stmts(&stmts);
        // Inner try's returns target its own enum; its epilogue re-wraps into
        // the outer try's enum so the outer finally still runs.
        assert!(
            code.contains("return __Flow1::Return("),
            "inner try return wraps inner flow: {code}"
        );
        assert!(
            code.contains("__Flow1::Return(v) => { return __Flow0::Return(v); }"),
            "inner epilogue re-wraps into outer flow: {code}"
        );
        assert!(
            code.contains("enum __Flow0") && code.contains("enum __Flow1"),
            "distinct flow enums per try: {code}"
        );
    }

    #[test]
    fn dynamic_lowering_try_around_await_emits_warning() {
        let stmts = parse_stmts("async function f() { try { await g(); } catch (e) { h(e); } }");
        let mut ctx = LowerCtx::new_dynamic(vec![]);
        let code = ctx.lower_stmts(&stmts);
        assert!(
            code.contains("// compile_warning: try/catch around `await` is best-effort only"),
            "await inside try flagged: {code}"
        );
    }

    #[test]
    fn dynamic_lowering_maps_dom_globals_to_jsdom_bridge() {
        let stmts = parse_stmts(
            r#"const el = document.getElementById("app");
const w = window.innerWidth;
const g = globalThis.location;
const s = self.closed;
const ua = navigator.userAgent;
const saved = localStorage.getItem("k");
const openRequest = indexedDB.open("app", 1);
const now = performance.now();
const scr = screen.width;"#,
        );
        let mut ctx = LowerCtx::new_dynamic(vec![]);
        let code = ctx.lower_stmts(&stmts);
        assert!(
            code.contains(
                "w3cos_core::intrinsics::call_method(&w3cos_runtime::jsdom::document_value()"
            ) && code.contains("Value::string(\"getElementById\")"),
            "document.* → jsdom document: {code}"
        );
        assert!(
            code.contains("Value::string(\"innerWidth\")"),
            "window.innerWidth: {code}"
        );
        assert!(
            code.contains("Value::string(\"location\")"),
            "globalThis.location: {code}"
        );
        assert!(
            code.contains("Value::string(\"closed\")"),
            "self.closed: {code}"
        );
        assert!(
            code.contains("Value::string(\"navigator\")")
                && code.contains("Value::string(\"userAgent\")"),
            "navigator.userAgent: {code}"
        );
        assert!(
            code.contains("Value::string(\"localStorage\")")
                && code.contains("Value::string(\"getItem\")"),
            "localStorage.getItem: {code}"
        );
        assert!(
            code.contains("Value::string(\"indexedDB\")")
                && code.contains("Value::string(\"open\")"),
            "indexedDB.open: {code}"
        );
        assert!(
            code.contains("Value::string(\"performance\")")
                && code.contains("Value::string(\"now\")"),
            "performance.now: {code}"
        );
        assert!(
            code.contains("Value::string(\"screen\")") && code.contains("Value::string(\"width\")"),
            "screen.width: {code}"
        );
    }

    #[test]
    fn dynamic_lowering_maps_timer_globals_to_window_methods() {
        let stmts = parse_stmts(
            r#"setTimeout(cb, 10);
const id = setInterval(cb, 5);
clearTimeout(id);
requestAnimationFrame(frame);
queueMicrotask(job);
const mq = matchMedia("(min-width: 100px)");
const cs = getComputedStyle(el);
const sel = getSelection();"#,
        );
        let mut ctx = LowerCtx::new_dynamic(vec![]);
        let code = ctx.lower_stmts(&stmts);
        for name in [
            "setTimeout",
            "setInterval",
            "clearTimeout",
            "requestAnimationFrame",
            "queueMicrotask",
            "matchMedia",
            "getComputedStyle",
            "getSelection",
        ] {
            assert!(
                code.contains(&format!("Value::string(\"{name}\")")),
                "{name} → window function value: {code}"
            );
        }
    }

    #[test]
    fn dynamic_lowering_preserves_void_expression_side_effects() {
        let stmts = parse_stmts("void reload();");
        let mut ctx = LowerCtx::new_dynamic(vec![]);
        let code = ctx.lower_stmts(&stmts);
        assert!(
            code.contains("let _ = w3cos_core::intrinsics::call(")
                && code.contains("Value::string(\"reload\")"),
            "void operand must still be evaluated: {code}"
        );
        assert!(
            code.contains("w3cos_core::Value::Undefined"),
            "void expression result: {code}"
        );
    }

    #[test]
    fn dynamic_lowering_maps_promise_json_and_web_globals() {
        let stmts = parse_stmts(
            r#"const p = new Promise((resolve) => resolve(1));
const q = Promise.resolve(2);
const all = Promise.all([p, q]);
const obj = JSON.parse("{\"a\":1}");
const text = JSON.stringify(obj);
const bin = atob("aGk=");
const enc = btoa(bin);
const copy = structuredClone(obj);
const response = fetch("/api", { method: "POST" });
const headers = new Headers({ "x-test": "one" });
const request = new Request("/api", { headers });
const synthetic = new Response("ok", { status: 201 });
const controller = new AbortController();
const signal = AbortSignal.abort("done");
const socket = new WebSocket("ws://127.0.0.1:9001");
const u = new URL("https://example.com/x");
const params = new URLSearchParams("a=1");"#,
        );
        let mut ctx = LowerCtx::new_dynamic(vec![]);
        let code = ctx.lower_stmts(&stmts);
        assert!(
            code.contains("w3cos_core::intrinsics::promise_new(vec!["),
            "new Promise: {code}"
        );
        assert!(
            code.contains("w3cos_core::intrinsics::promise_resolve(__args)"),
            "Promise.resolve facade: {code}"
        );
        assert!(
            code.contains("w3cos_core::intrinsics::promise_all(__args)"),
            "Promise.all facade: {code}"
        );
        assert!(
            code.matches("w3cos_core::json_value()").count() >= 2,
            "JSON parse/stringify must use the shared Core facade: {code}"
        );
        assert!(
            code.contains("w3cos_core::web::atob(__args)"),
            "atob: {code}"
        );
        assert!(
            code.contains("w3cos_core::web::btoa(__args)"),
            "btoa: {code}"
        );
        assert!(
            code.contains("w3cos_core::web::structured_clone(__args)"),
            "structuredClone: {code}"
        );
        assert!(
            code.contains("w3cos_runtime::fetch::fetch_function()"),
            "interned fetch facade: {code}"
        );
        assert!(
            !code.contains("w3cos_core::Value::function(|_this, __args| w3cos_runtime::fetch::fetch_value(__args))"),
            "fetch must not allocate a new function Value on every read: {code}"
        );
        assert!(
            code.contains("Value::string(\"WebSocket\")"),
            "WebSocket facade: {code}"
        );
        for constructor in [
            "Headers",
            "Request",
            "Response",
            "AbortController",
            "AbortSignal",
        ] {
            assert!(
                code.contains(&format!("Value::string(\"{constructor}\")")),
                "{constructor} facade: {code}"
            );
        }
        assert!(
            code.contains("w3cos_core::web::url_new(vec!["),
            "new URL: {code}"
        );
        assert!(
            code.contains("w3cos_core::web::url_search_params_new(vec!["),
            "new URLSearchParams: {code}"
        );
    }

    #[test]
    fn dynamic_lowering_intl_uses_web_runtime() {
        let stmts = parse_stmts("const nf = Intl.NumberFormat;");
        let mut ctx = LowerCtx::new_dynamic(vec![]);
        let code = ctx.lower_stmts(&stmts);
        assert!(
            code.contains("w3cos_core::web::intl_value()"),
            "Intl runtime object: {code}"
        );
    }

    #[test]
    fn dynamic_lowering_number_preserves_standard_static_predicates() {
        let stmts =
            parse_stmts("const safe = Number.isSafeInteger(1); const finite = Number.isFinite(1);");
        let mut ctx = LowerCtx::new_dynamic(vec![]);
        let code = ctx.lower_stmts(&stmts);
        // Statics live on Core's realm `Number` (see core number tests).
        assert!(
            code.contains("isSafeInteger"),
            "Number.isSafeInteger: {code}"
        );
        assert!(code.contains("isFinite"), "Number.isFinite: {code}");
        assert!(
            code.contains("w3cos_core::number_value()"),
            "Number constructor: {code}"
        );
    }

    #[test]
    fn dynamic_lowering_destructuring_reassignment() {
        let stmts = parse_stmts("[a, b] = arr; ({x, y: {z}} = obj);");
        let mut ctx = LowerCtx::new_dynamic(vec![]);
        let code = ctx.lower_stmts(&stmts);
        assert!(
            code.contains("let __assign_value =")
                && code.contains("Value::string(\"arr\")")
                && code.contains("a = w3cos_core::intrinsics::get_property(&__assign_value")
                && code.contains("b = w3cos_core::intrinsics::get_property(&__assign_value"),
            "array destructuring assignment: {code}"
        );
        assert!(
            code.contains("x = w3cos_core::intrinsics::get_property(&__assign_value")
                && code.contains("z = w3cos_core::intrinsics::get_property(")
                && code.contains("Value::string(\"y\")")
                && code.contains("Value::string(\"z\")"),
            "object destructuring assignment: {code}"
        );
        assert!(
            !code.contains("/* pattern assign */"),
            "no placeholder left: {code}"
        );
    }

    #[test]
    fn dynamic_lowering_hoists_var_declarations_for_closures() {
        // A closure created before the `var` line must still see the binding:
        // the var is pre-declared at the fn top and the declaration lowers to
        // an assignment.
        let stmts =
            parse_stmts("function f() { const g = () => result; var result = 42; return g(); }");
        let mut ctx = LowerCtx::new_dynamic(vec![]);
        let code = ctx.lower_stmts(&stmts);
        let decl_pos = code
            .find("let mut result = w3cos_core::Value::Undefined;")
            .expect("hoisted predecl: {code}");
        let closure_pos = code
            .find("let mut result = result.clone();")
            .expect("capture: {code}");
        let assign_pos = code
            .find("result = w3cos_core::Value::Number(42.0);")
            .expect("var as assignment: {code}");
        assert!(
            decl_pos < closure_pos && closure_pos < assign_pos,
            "predecl → closure capture → assignment: {code}"
        );
        // `var` in a nested block hoists to the fn top as well.
        let stmts = parse_stmts("function f() { if (x) { var y = 1; } return y; }");
        let mut ctx = LowerCtx::new_dynamic(vec![]);
        let code = ctx.lower_stmts(&stmts);
        assert!(
            code.contains("let mut y = w3cos_core::Value::Undefined;"),
            "block-nested var hoisted: {code}"
        );
    }

    #[test]
    fn dynamic_lowering_boxes_self_referential_initializer() {
        let stmts = parse_stmts(
            "function createId() { const id = function () { return id; }; return id; }",
        );
        let mut ctx = LowerCtx::new_dynamic(vec![]);
        let code = ctx.lower_stmts(&stmts);
        assert!(
            code.contains(
                "let id = std::rc::Rc::new(std::cell::RefCell::new(w3cos_core::Value::Undefined));"
            ),
            "self-referential binding gets a shared cell: {code}"
        );
        assert!(
            code.contains("let mut id = id.clone();")
                && code.contains("return (*id.borrow()).clone();")
                && code.contains("*id.borrow_mut() ="),
            "closure captures the cell and initialization writes through it: {code}"
        );
    }

    #[test]
    fn dynamic_lowering_foreach_binds_item_and_index() {
        let stmts = parse_stmts("items.forEach((value, key) => { seen = key; });");
        let mut ctx = LowerCtx::new_dynamic(vec![]);
        let code = ctx.lower_stmts(&stmts);
        assert!(
            code.contains("for (__index, __item) in")
                && code.contains(".iter().enumerate()")
                && code.contains("Value::string(\"items\")"),
            "enumerate loop: {code}"
        );
        assert!(
            code.contains("let mut value = __item;")
                && code.contains("let mut key = w3cos_core::Value::Number(__index as f64);"),
            "item + index params bound: {code}"
        );
    }

    #[test]
    fn dynamic_lowering_nested_fn_decl_captures_as_closure() {
        let stmts = parse_stmts(
            "function outer() { const x = 1; function inner() { return x + 1; } return inner(); }",
        );
        let mut ctx = LowerCtx::new_dynamic(vec![]);
        let code = ctx.lower_stmts(&stmts);
        assert!(
            code.contains("let mut inner = w3cos_core::Value::Undefined;"),
            "nested fn name hoisted: {code}"
        );
        assert!(
            code.contains("inner = {")
                && code.contains("let mut x = x.clone();")
                && code.contains("w3cos_core::Value::function(move |__this, __args|"),
            "nested fn → capturing closure value: {code}"
        );
        // Self-recursive nested fns keep the fn-item form (name must be in scope).
        let stmts = parse_stmts(
            "function outer() { function fib(n) { if (n < 2) { return n; } return fib(n-1) + fib(n-2); } return fib(10); }",
        );
        let mut ctx = LowerCtx::new_dynamic(vec![]);
        let code = ctx.lower_stmts(&stmts);
        assert!(
            code.contains("fn fib(__args: Vec<w3cos_core::Value>) -> w3cos_core::Value"),
            "self-recursive nested fn keeps fn item: {code}"
        );
        assert!(
            code.contains(
                "fib(vec![w3cos_core::intrinsics::subtract(&n.clone(), &w3cos_core::Value::Number(1.0)).clone()])"
            ) || code.contains(
                "fib(vec![w3cos_core::intrinsics::subtract(&n, &w3cos_core::Value::Number(1.0))"
            ),
            "recursive call uses the direct fn-item form: {code}"
        );
        assert!(
            !code.contains("let mut fib = w3cos_core::Value::Undefined;"),
            "fn-item names are not hoisted (would shadow the item): {code}"
        );
    }

    #[test]
    fn dynamic_module_expressions_use_the_shared_binary_intrinsics() {
        let stmts = parse_stmts(
            r#"
const arithmetic = a - b * c / d % e ** f;
const equality = a == b || a != b || a === b || a !== b;
const ordering = a < b || a <= b || a > b || a >= b;
const bits = (a & b) | (a ^ b) | (a << b) | (a >> b) | (a >>> b);
const membership = key in object;
const inheritance = object instanceof Constructor;
"#,
        );
        let mut ctx = LowerCtx::new_dynamic(vec![]);
        let code = ctx.lower_stmts(&stmts);

        for intrinsic in [
            "subtract",
            "multiply",
            "divide",
            "remainder",
            "exponentiate",
            "abstract_equal",
            "strict_equal",
            "logical_not",
            "less_than",
            "less_than_or_equal",
            "greater_than",
            "greater_than_or_equal",
            "bitwise_and",
            "bitwise_or",
            "bitwise_xor",
            "left_shift",
            "signed_right_shift",
            "unsigned_right_shift",
            "in_operator",
            "instance_of",
        ] {
            assert!(
                code.contains(&format!("w3cos_core::intrinsics::{intrinsic}(")),
                "missing shared {intrinsic} intrinsic: {code}"
            );
        }
        assert!(
            !code.contains(".js_sub(")
                && !code.contains(".js_mul(")
                && !code.contains(".js_div(")
                && !code.contains(".js_rem(")
                && !code.contains(".js_pow(")
                && !code.contains("class::instance_of("),
            "module initialization must not bypass the shared binary ABI: {code}"
        );
    }

    #[test]
    fn dynamic_module_operations_cannot_bypass_the_shared_semantic_abi() {
        let stmts = parse_stmts(
            r#"
const read = object[key];
object[key] = read;
object.count += 2;
object.count++;
object.method(read);
callable(read);
const made = new Constructor(read);
delete object[key];
const optional = object?.method?.(read);
const pending = new Promise((resolve) => resolve(read));
const ready = Promise.resolve(read);
const Derived = class extends Base {
  constructor(value) { super(value); }
  method() { return super.read() + super.value; }
};
"#,
        );
        let mut ctx = LowerCtx::new_dynamic(vec![]).with_classes(class_names(&["Base"]));
        let code = ctx.lower_stmts(&stmts);

        for intrinsic in [
            "get_property",
            "set_property",
            "delete_property",
            "call_method",
            "call",
            "construct",
            "add",
            "promise_new",
            "promise_resolve",
            "super_construct",
            "super_call",
            "super_get",
        ] {
            assert!(
                code.contains(&format!("w3cos_core::intrinsics::{intrinsic}(")),
                "missing shared {intrinsic} intrinsic: {code}"
            );
        }
        for bypass in [
            ".get_property(",
            ".set_property(",
            ".delete_property(",
            ".call_method(",
            ".js_add(",
            "w3cos_core::class::construct(",
            "w3cos_core::class::super_",
            "w3cos_core::promise::new(",
            "w3cos_core::promise::resolve(",
        ] {
            assert!(
                !code.contains(bypass),
                "direct semantic bypass {bypass} reintroduced: {code}"
            );
        }
    }

    #[test]
    fn sanitize_ident_covers_rust_reserved_keywords() {
        for kw in [
            "override", "final", "try", "yield", "gen", "typeof", "macro",
        ] {
            assert_eq!(sanitize_ident(kw), format!("{kw}_"));
        }
    }

    #[test]
    fn sanitize_ident_escapes_prelude_and_helper_names() {
        for name in [
            "Ok",
            "Err",
            "Some",
            "None",
            "Result",
            "Option",
            "Box",
            "Vec",
            "String",
            "Clone",
            "Default",
            "FnOnce",
            "drop",
            "size_of",
            "__w3cos_esm_get",
            // main-only reserved names folded into the same set
            "Array",
            "Map",
            "Object",
            "std",
            "i32",
            "__w3cos_site_binding",
            // aot-only reserved names
            "AsyncFn",
            "Debug",
            "Hash",
            "__w3cos_esm_instantiate",
        ] {
            assert_eq!(sanitize_ident(name), format!("{name}_"), "{name}");
            assert_eq!(binding_rust_ident(name), format!("{name}_"), "{name}");
        }
        // A name that is not reserved stays put, including one that only
        // looks like an escaped prelude item. The alias must not add a
        // second underscore (`Ok__`).
        assert_eq!(sanitize_ident("Ok_"), "Ok_");
        assert_eq!(binding_rust_ident("Ok_"), "Ok_");
        assert_eq!(sanitize_ident("notReserved"), "notReserved");
        assert_eq!(sanitize_ident("ok"), "ok");
    }

    #[test]
    fn binding_rust_ident_escapes_prelude_names_and_keeps_other_names() {
        assert!(super::RESERVED_GENERATED_IDENTS.is_sorted());
        assert!(
            super::RESERVED_GENERATED_IDENTS
                .windows(2)
                .all(|pair| pair[0] != pair[1]),
            "reserved names must be unique"
        );
        // Unified with sanitize_ident: #525 expected the keyword-only form
        // (`sanitize_ident("Ok") == "Ok"`) and a second suffix from
        // binding_rust_ident. This branch escapes inside sanitize_ident, so
        // both functions return `Ok_` and must not produce `Ok__`.
        for name in [
            "Ok", "Err", "Some", "None", "Result", "Option", "Box", "Vec", "String",
        ] {
            assert_eq!(binding_rust_ident(name), format!("{name}_"));
            assert_eq!(sanitize_ident(name), format!("{name}_"));
        }
        assert_eq!(binding_rust_ident("foo"), "foo");
        assert_eq!(binding_rust_ident("type"), "type_");
        assert_eq!(binding_rust_ident("$ok"), "_dok");
        assert_eq!(sanitize_ident("type"), "type_");
        assert_eq!(sanitize_ident("$ok"), "_dok");
    }

    #[test]
    fn prelude_named_local_does_not_hide_result_ok_in_try() {
        let stmts =
            parse_stmts("function f(Ok) { try { return Ok; } catch (Err) { return Err; } }");
        let mut ctx = LowerCtx::new_dynamic(vec![]);
        let code = ctx.lower_stmts(&stmts);
        assert!(
            code.contains("Ok(flow)"),
            "try/catch must keep matching Result::Ok: {code}"
        );
        assert!(
            code.contains("Err(__payload") || code.contains("Err(__rethrown"),
            "try/catch must keep matching Result::Err: {code}"
        );
        assert!(
            !code.contains("let mut Ok ") && !code.contains("let Ok ") && !code.contains("(Ok:"),
            "parameter Ok must not be emitted as the bare prelude variant: {code}"
        );
        assert!(
            code.contains("Ok_"),
            "parameter Ok is still referenced under its escaped Rust name: {code}"
        );
        assert!(
            !code.contains("Ok__"),
            "escaped Ok must not be suffixed twice: {code}"
        );
    }

    #[test]
    fn dynamic_lowering_keeps_the_string_global() {
        let stmts = parse_stmts("const s = String(1);");
        let mut ctx = LowerCtx::new_dynamic(vec![]);
        let code = ctx.lower_stmts(&stmts);
        assert!(
            code.contains("w3cos_core::string_value()"),
            "unshadowed String stays the JS global: {code}"
        );
    }

    #[test]
    fn dynamic_lowering_local_string_shadows_the_global() {
        let stmts = parse_stmts("function String(x) { return x; } const s = String(1);");
        let mut ctx = LowerCtx::new_dynamic(vec![]);
        let code = ctx.lower_stmts(&stmts);
        assert!(
            code.contains("String_"),
            "local String uses the escaped Rust ident: {code}"
        );
        assert!(
            !code.contains("string_value()"),
            "local String must not resolve to the global: {code}"
        );
    }

    #[test]
    fn dynamic_lowering_unbound_prelude_name_reads_the_js_property() {
        let stmts = parse_stmts("const s = Ok;");
        let mut ctx = LowerCtx::new_dynamic(vec![]);
        let code = ctx.lower_stmts(&stmts);
        assert!(
            code.contains("Value::string(\"Ok\")"),
            "free Ok reads the JS property Ok: {code}"
        );
        assert!(
            !code.contains("Value::string(\"Ok_\")"),
            "free Ok must not read the escaped spelling: {code}"
        );
    }

    #[test]
    fn dynamic_lowering_local_bindings_shadow_globals() {
        let stmts = parse_stmts(
            r#"const document = { title: "mine" };
const t = document.title;
function f(window) { return window.x; }"#,
        );
        let mut ctx = LowerCtx::new_dynamic(vec![]);
        let code = ctx.lower_stmts(&stmts);
        assert!(
            !code.contains("w3cos_runtime::jsdom::document_value()"),
            "local `document` shadows the global: {code}"
        );
        assert!(
            code.contains("w3cos_core::intrinsics::get_property_checked(&document.clone()")
                && code.contains("Value::string(\"title\")"),
            "shadowed member read: {code}"
        );
        assert!(
            code.contains("return w3cos_core::intrinsics::get_property_checked(&window")
                && code.contains("Value::string(\"x\")"),
            "fn param `window` shadows the global: {code}"
        );
    }

    #[test]
    fn dynamic_lowering_collects_rest_parameters() {
        let stmts =
            parse_stmts("function createInstance(ctor, ...rest) { return [ctor, rest.length]; }");
        let mut ctx = LowerCtx::new_dynamic(vec![]);
        let code = ctx.lower_stmts(&stmts);
        assert!(
            code.contains(
                "let mut rest = w3cos_core::Value::array(__args.iter().skip(1).cloned().collect());"
            ),
            "rest parameter collects every remaining argument: {code}"
        );
    }

    #[test]
    fn lowers_await() {
        let stmts = parse_stmts("async function f() { const x = await fetchData(); return x; }");
        let mut ctx = LowerCtx::new(vec![]);
        let code = ctx.lower_stmts(&stmts);
        assert!(code.contains("fetchData().await"), "await expr: {code}");
    }

    #[test]
    fn lowers_for_of() {
        let stmts = parse_stmts("for (const item of items) { process(item); }");
        let mut ctx = LowerCtx::new(vec![]);
        let code = ctx.lower_stmts(&stmts);
        assert!(code.contains("for item in items.iter()"), "for-of: {code}");
        assert!(code.contains("process(item)"), "for-of body: {code}");
    }

    #[test]
    fn lowers_switch() {
        let stmts = parse_stmts("switch (x) { case 1: a(); break; default: b(); }");
        let mut ctx = LowerCtx::new(vec![]);
        let code = ctx.lower_stmts(&stmts);
        assert!(code.contains("match x"), "switch → match: {code}");
        assert!(code.contains("1 =>"), "case arm: {code}");
        assert!(code.contains("_ =>"), "default arm: {code}");
    }

    #[test]
    fn lowers_optional_chaining() {
        let stmts = parse_stmts("const v = obj?.prop;");
        let mut ctx = LowerCtx::new(vec![]);
        let code = ctx.lower_stmts(&stmts);
        assert!(code.contains("as_ref().map("), "optional chain: {code}");
    }

    fn class_names(names: &[&str]) -> HashSet<String> {
        names.iter().map(|name| name.to_string()).collect()
    }

    #[test]
    fn lowers_new_expr_to_class_construct() {
        let stmts = parse_stmts("const v = new EditorView({});");
        let mut ctx = LowerCtx::new_dynamic(vec![]).with_classes(class_names(&["EditorView"]));
        let code = ctx.lower_stmts(&stmts);
        assert!(
            code.contains("w3cos_core::intrinsics::construct(&EditorView(), vec!["),
            "new on a class → construct(&EditorView(), ...): {code}"
        );
    }

    #[test]
    fn lowers_new_expr_for_plain_functions_through_construct() {
        // Not a class and not a builtin special-case: still routed through
        // construct() so constructor-functions-as-objects work.
        let stmts = parse_stmts("const w = new makeWidget(1);");
        let renames = vec![("makeWidget".to_string(), "m0_makeWidget".to_string())];
        let mut ctx = LowerCtx::new_dynamic(renames);
        let code = ctx.lower_stmts(&stmts);
        assert!(
            code.contains("w3cos_core::intrinsics::construct(&makeWidget_value()"),
            "new on a function value → construct: {code}"
        );
        // Error and Map both route through construct on their runtime class
        // values, preserving constructor semantics without codegen-only paths.
        let stmts = parse_stmts("const m = new Map([\"a\", 1]); const e = new Error(\"x\");");
        let mut ctx = LowerCtx::new_dynamic(vec![]);
        let code = ctx.lower_stmts(&stmts);
        assert!(
            code.contains(
                "w3cos_core::intrinsics::construct(&w3cos_core::collections::map_class(), vec!["
            ),
            "new Map → construct on the collections class: {code}"
        );
        assert!(
            code.contains(
                "w3cos_core::intrinsics::construct(&w3cos_core::error_class(\"Error\"), vec!["
            ),
            "new Error → construct on the runtime error class: {code}"
        );
    }

    #[test]
    fn lowers_map_set_globals_to_collection_classes() {
        let stmts = parse_stmts(
            "const m = new Map(); const s = new Set([1]); const wm = new WeakMap(); const ws = new WeakSet(); const ok = m instanceof Map; const M = Map; const S = Set;",
        );
        let mut ctx = LowerCtx::new_dynamic(vec![]);
        let code = ctx.lower_stmts(&stmts);
        for (ctor, class_fn) in [
            ("new Map()", "map_class"),
            ("new Set()", "set_class"),
            ("new WeakMap()", "weak_map_class"),
            ("new WeakSet()", "weak_set_class"),
        ] {
            assert!(
                code.contains(&format!(
                    "w3cos_core::intrinsics::construct(&w3cos_core::collections::{class_fn}(), vec!["
                )),
                "{ctor} → construct on the collections class: {code}"
            );
        }
        assert!(
            code.contains(
                "w3cos_core::intrinsics::instance_of(&m.clone(), &w3cos_core::collections::map_class())"
            ),
            "instanceof Map → shared instance_of intrinsic: {code}"
        );
        // Bare `Map`/`Set` references resolve to the class singletons.
        assert!(
            code.contains("let mut M = w3cos_core::collections::map_class();"),
            "Map as a value: {code}"
        );
        assert!(
            code.contains("let mut S = w3cos_core::collections::set_class();"),
            "Set as a value: {code}"
        );
    }

    #[test]
    fn lowers_proxy_to_dynamic_runtime_constructor() {
        let stmts =
            parse_stmts("const p = new Proxy({}, { get(target, key) { return target[key]; } });");
        let mut ctx = LowerCtx::new_dynamic(vec![]);
        let code = ctx.lower_stmts(&stmts);
        assert!(
            code.contains("w3cos_core::intrinsics::construct(&w3cos_core::proxy_class(), vec!["),
            "new Proxy → dynamic proxy runtime: {code}"
        );
    }

    #[test]
    fn array_facade_exposes_is_array() {
        let stmts = parse_stmts("const result = Array.isArray([]);");
        let mut ctx = LowerCtx::new_dynamic(vec![]);
        let code = ctx.lower_stmts(&stmts);
        assert!(
            code.contains("w3cos_core::array_value()"),
            "Array.isArray must use the shared Core facade: {code}"
        );
    }

    #[test]
    fn lowers_regexp_literals_to_runtime_values() {
        let stmts = parse_stmts(
            "const color = /^#?([0-9A-Fa-f]{6})$/i; const result = value.match(color);",
        );
        let mut ctx = LowerCtx::new_dynamic(vec![]);
        let code = ctx.lower_stmts(&stmts);
        assert!(
            code.contains("w3cos_core::regexp::create(\"^#?([0-9A-Fa-f]{6})$\", \"i\")"),
            "regexp literal → runtime value: {code}"
        );
        assert!(
            code.contains("w3cos_core::intrinsics::call_method(")
                && code.contains("Value::string(\"match\")"),
            "reserved Rust words must remain unchanged as JS property keys: {code}"
        );
    }

    #[test]
    fn dynamic_delete_removes_member_property() {
        let stmts = parse_stmts("delete options.model; delete options[key];");
        let mut ctx = LowerCtx::new_dynamic(vec![]);
        let code = ctx.lower_stmts(&stmts);
        assert!(
            code.contains("w3cos_core::intrinsics::delete_property(")
                && code.contains("Value::string(\"model\")")
                && code.contains("Value::string(\"options\")")
                && code.contains("Value::string(\"key\")"),
            "delete must perform a runtime property mutation: {code}"
        );
    }

    #[test]
    fn typed_array_globals_use_core_backing_storage() {
        let stmts = parse_stmts("const lines = new Uint16Array(4); lines.set([0, 2], 0);");
        let mut ctx = LowerCtx::new_dynamic(vec![]);
        let code = ctx.lower_stmts(&stmts);
        assert!(
            code.contains("w3cos_core::binary::typed_array_class(\"Uint16Array\")")
                && code.contains("w3cos_core::intrinsics::call_method(&lines.clone()")
                && code.contains("Value::string(\"set\")"),
            "typed arrays need indexed runtime storage: {code}"
        );
    }

    #[test]
    fn class_method_property_keys_keep_js_reserved_words() {
        let statements = parse_stmts("const Matcher = class { match(value) { return value; } };");
        let mut ctx = LowerCtx::new_dynamic(vec![]);
        let code = ctx.lower_stmts(&statements);
        assert!(
            code.contains("w3cos_core::intrinsics::define_method(&__proto")
                && code.contains("Value::string(\"match\")")
                && !code.contains("Value::string(\"match_\")"),
            "Rust identifier sanitization must not alter JS property keys: {code}"
        );
    }

    #[test]
    fn lowers_reflect_construct_to_class_runtime() {
        // Reflect.construct(target, args) → core Reflect namespace, whose
        // `construct` routes through the class runtime (Monaco's DI
        // instantiates services through it; see core reflect tests).
        let stmts = parse_stmts("const o = Reflect.construct(Target, [1, 2]);");
        let mut ctx = LowerCtx::new_dynamic(vec![]);
        let code = ctx.lower_stmts(&stmts);
        assert!(
            code.contains("w3cos_core::reflect_value()") && code.contains("\"construct\""),
            "Reflect.construct → core Reflect namespace: {code}"
        );
    }

    #[test]
    fn lowers_symbol_iterator_to_runtime_key() {
        let statements = parse_stmts("const iterator = value[Symbol.iterator]();");
        let mut context = LowerCtx::new_dynamic(vec![]);
        let code = context.lower_stmts(&statements);

        // The core Symbol facade maps `iterator` to `__w3cos_symbol_iterator`.
        assert!(
            code.contains("w3cos_core::symbol_value()") && code.contains("\"iterator\""),
            "well-known iterator symbol: {code}"
        );
    }

    #[test]
    fn lowers_symbol_for_to_stable_registry_key() {
        let statements = parse_stmts("const element = Symbol.for('react.element');");
        let mut context = LowerCtx::new_dynamic(vec![]);
        let code = context.lower_stmts(&statements);

        assert!(
            code.contains("w3cos_core::symbol_value()")
                && code.contains("w3cos_core::intrinsics::call_method(")
                && code.contains("Value::string(\"for\")"),
            "Symbol.for registry facade: {code}"
        );
    }

    #[test]
    fn condition_position_logical_ops_lower_to_native_bool_short_circuit() {
        let stmts = parse_stmts(
            "if (a && (b || !c)) { f(); }\nwhile (x || y) { g(); }\nlet t = (p && q) ? 1 : 2;\ndo { h(); } while (m && n);\nfor (; i && j; ) { k(); }",
        );
        let mut ctx = LowerCtx::new_dynamic(vec![]);
        let code = ctx.lower_stmts(&stmts);
        // No Value is materialized for a logical operator that only feeds a
        // truthiness test: no `let __l` binding, no outer `.to_bool()` on it.
        assert!(
            !code.contains("let __l"),
            "condition-position logical operators must not bind __l: {code}"
        );
        assert!(
            code.contains(".to_bool() && (") && code.contains(".to_bool() || ("),
            "native short-circuit over operand truthiness: {code}"
        );
        assert!(
            code.contains("(!(") && code.contains(".to_bool())"),
            "`!` operand in condition position is a native bool: {code}"
        );
        assert!(
            !code.contains("logical_not"),
            "`!c` inside a condition does not build a Value: {code}"
        );
    }

    #[test]
    fn value_position_logical_ops_keep_single_evaluation_operand_value() {
        let stmts = parse_stmts("let v = a || b;\nlet w = a && b;\nlet z = a ?? b;");
        let mut ctx = LowerCtx::new_dynamic(vec![]);
        let code = ctx.lower_stmts(&stmts);
        assert!(
            code.contains("if __l.to_bool() { __l } else {"),
            "value-position || returns the left operand Value: {code}"
        );
        assert!(
            code.contains("else { __l } }"),
            "value-position && returns the left operand Value when falsy: {code}"
        );
        assert!(
            code.contains("if __l.is_nullish() {"),
            "value-position ?? tests nullishness: {code}"
        );
    }

    #[test]
    fn bang_over_logical_tests_truthiness_without_intermediate_value() {
        let stmts = parse_stmts("let v = !(a && b);\nlet w = !!x;\nlet u = !y;");
        let mut ctx = LowerCtx::new_dynamic(vec![]);
        let code = ctx.lower_stmts(&stmts);
        assert!(
            code.contains("w3cos_core::Value::Bool(!((") && !code.contains("let __l"),
            "`!(a && b)` lowers to a native bool short-circuit: {code}"
        );
        assert!(
            code.contains("w3cos_core::intrinsics::logical_not("),
            "plain `!y` keeps the logical_not intrinsic: {code}"
        );
    }

    #[test]
    fn static_nullish_coalescing_unwraps_option() {
        let stmts = parse_stmts("let v = a ?? b;");
        let mut ctx = LowerCtx::new(vec![]);
        let code = ctx.lower_stmts(&stmts);
        assert!(
            code.contains("(a).unwrap_or_else(|| b)") && !code.contains("/* ?? */"),
            "static ?? keeps Option payload, evaluates rhs lazily: {code}"
        );
    }

    #[test]
    fn lowers_reflect_feature_detection_with_balanced_facade() {
        // DOMPurify destructures this expression at module scope. Keep the
        // `&&` value semantics and resolve the core Reflect namespace.
        let stmts =
            parse_stmts("let { apply, construct } = typeof Reflect !== 'undefined' && Reflect;");
        let mut ctx = LowerCtx::new_dynamic(vec![]);
        let code = ctx.lower_stmts(&stmts);
        assert!(
            code.contains("if __l.to_bool()") && code.contains("else { __l }"),
            "logical-and preserves the selected operand: {code}"
        );
        assert!(
            code.contains("w3cos_core::reflect_value()"),
            "Reflect resolves to the core namespace: {code}"
        );
    }

    #[test]
    fn lowers_instanceof_through_class_runtime() {
        let stmts = parse_stmts("const ok = dog instanceof Animal;");
        let mut ctx = LowerCtx::new_dynamic(vec![]).with_classes(class_names(&["Animal"]));
        let code = ctx.lower_stmts(&stmts);
        assert!(
            code.contains("w3cos_core::intrinsics::instance_of(") && code.contains("&Animal()"),
            "instanceof → shared instance_of intrinsic: {code}"
        );
    }

    #[test]
    fn lowers_class_call_without_new_via_construct() {
        let stmts = parse_stmts("const o = Widget(1);");
        let mut ctx = LowerCtx::new_dynamic(vec![]).with_classes(class_names(&["Widget"]));
        let code = ctx.lower_stmts(&stmts);
        assert!(
            code.contains("w3cos_core::intrinsics::construct(&Widget(), vec!["),
            "class call without new → construct: {code}"
        );
    }

    #[test]
    fn lowers_class_expression_with_extends_super_and_privates() {
        let stmts = parse_stmts(
            r#"const Dog = class Dog extends Animal {
  #tag = "dog";
  ["ready"] = true;
  constructor(name, bark) { super(name); this.bark = bark; }
  get label() { return this.name; }
  set label(v) { this.name = v; }
  describe() { return super.kind() + super.sound + this.#tag; }
  static make(name) { return new Animal(name); }
  static { this.count = 0; }
};"#,
        );
        let mut ctx = LowerCtx::new_dynamic(vec![]).with_classes(class_names(&["Animal"]));
        let code = ctx.lower_stmts(&stmts);

        // Eagerly built class value through the shared Core class builder.
        assert!(
            code.contains(
                "w3cos_core::intrinsics::create_class_with_initializer(&__ctor, Some(&__parent), &__initializer)"
            ),
            "shared class object builder: {code}"
        );
        // Parent is evaluated once; Core wires prototype and static inheritance.
        assert!(code.contains("let __parent = Animal();"), "parent: {code}");
        // super(...) in ctor → shared super intrinsic; field init afterwards.
        assert!(
            code.contains(
                "w3cos_core::intrinsics::super_construct(&__this, &__parent, vec![name.clone()"
            ),
            "super ctor: {code}"
        );
        assert!(
            code.contains("w3cos_core::intrinsics::set_property(&__obj, &__key")
                && code.contains("Value::string(\"bark\")"),
            "this.bark assignment: {code}"
        );
        // Getter/setter conventions on the prototype.
        assert!(
            code.contains("Value::string(\"__w3cos_getter_label\")"),
            "getter install: {code}"
        );
        assert!(
            code.contains("Value::string(\"__w3cos_setter_label\")"),
            "setter install: {code}"
        );
        // super.method() / super.prop
        assert!(
            code.contains(
                "w3cos_core::intrinsics::super_call(&__this, &__parent, &w3cos_core::Value::string(\"kind\"), vec![])"
            ),
            "super method: {code}"
        );
        assert!(
            code.contains(
                "w3cos_core::intrinsics::super_get(&__this, &__parent, &w3cos_core::Value::string(\"sound\"))"
            ),
            "super get: {code}"
        );
        // Private field uses the shared hidden Core slot, not a string key.
        assert!(
            code.contains("w3cos_core::intrinsics::define_private(&__this, &__args[0]")
                && code.contains("w3cos_core::intrinsics::get_private(&__this.clone()")
                && code.contains("Value::string(\"tag\")"),
            "shared private slot: {code}"
        );
        assert!(
            code.contains("let __field_key_0 = w3cos_core::Value::from(\"ready\")")
                && code.contains("let __field_key_0 = __field_key_0.clone();")
                && code.contains(
                    "w3cos_core::intrinsics::define_field(&__this, &w3cos_core::Value::string(&__field_key_0.to_js_string())"
                ),
            "computed field key is captured once: {code}"
        );
        // Static method installed on the class object; static block runs in place.
        assert!(
            code.contains("w3cos_core::intrinsics::define_method(&__class")
                && code.contains("Value::string(\"make\")"),
            "static method: {code}"
        );
        assert!(
            code.contains("Value::string(\"count\")")
                && code.contains("w3cos_core::intrinsics::set_property(&__obj"),
            "static block assignment via this = class object: {code}"
        );
        // Shared Core owns constructor / prototype / raw-ctor wiring.
        assert!(
            code.contains(
                "w3cos_core::intrinsics::create_class_with_initializer(&__ctor, Some(&__parent), &__initializer)"
            )
                && code.contains("let __proto = w3cos_core::intrinsics::get_property(&__class"),
            "wiring: {code}"
        );
    }

    #[test]
    fn lowers_static_super_via_parent_class_object() {
        let stmts = parse_stmts(
            "const S = class extends Base { static go() { return super.run() + super.speed; } };",
        );
        let mut ctx = LowerCtx::new_dynamic(vec![]).with_classes(class_names(&["Base"]));
        let code = ctx.lower_stmts(&stmts);
        assert!(
            code.contains(
                "let __super_fn = w3cos_core::intrinsics::get_property(&__parent, &w3cos_core::Value::string(\"run\"))"
            ) && code.contains("w3cos_core::intrinsics::call(&__super_fn"),
            "static super call → parent class object: {code}"
        );
        assert!(
            code.contains(
                "w3cos_core::intrinsics::get_property(&__parent, &w3cos_core::Value::string(\"speed\"))"
            ),
            "static super read → parent class object: {code}"
        );
    }

    #[test]
    fn lowers_private_brand_check_via_shared_core_brand() {
        let stmts = parse_stmts("const P = class P { #x = 1; has(o) { return #x in o; } };");
        let mut ctx = LowerCtx::new_dynamic(vec![]);
        let code = ctx.lower_stmts(&stmts);
        assert!(
            code.contains(
                "w3cos_core::intrinsics::has_private(&o.clone(), &__brand.borrow().clone())"
            ),
            "#x in o → shared private brand: {code}"
        );
    }

    #[test]
    fn lowers_nested_class_declaration_statement() {
        let stmts = parse_stmts(
            "function f() { class Local { constructor() { this.ok = true; } } return new Local(); }",
        );
        let mut ctx = LowerCtx::new_dynamic(vec![]);
        let code = ctx.lower_stmts(&stmts);
        assert!(
            code.contains("let mut Local = w3cos_core::Value::Undefined;")
                && code.contains("Local = { let __brand = ")
                && code.contains("let __ctor = ")
                && code.contains(
                    "w3cos_core::intrinsics::create_class_with_initializer(&__ctor, None, &__initializer)"
                ),
            "nested class → hoisted local class value: {code}"
        );
        assert!(
            code.contains("w3cos_core::intrinsics::construct(&Local.clone(), vec![])"),
            "new on the local class: {code}"
        );
    }

    #[test]
    fn lowers_derived_class_expression_without_ctor_forwards_to_super() {
        let stmts = parse_stmts("const B = class extends A { };");
        let mut ctx = LowerCtx::new_dynamic(vec![]).with_classes(class_names(&["A"]));
        let code = ctx.lower_stmts(&stmts);
        assert!(
            code.contains("w3cos_core::intrinsics::super_construct(&__this, &__parent, __args)"),
            "synthesized forwarding ctor: {code}"
        );
    }

    #[test]
    fn lowers_this_and_member_compound_assignment_in_class_scope() {
        let stmts =
            parse_stmts("const C = class C { bump() { this.x += 2; this.y++; return this.x; } };");
        let mut ctx = LowerCtx::new_dynamic(vec![]);
        let code = ctx.lower_stmts(&stmts);
        assert!(
            code.contains("let __old = w3cos_core::intrinsics::get_property(&__obj, &__key)")
                && code.contains("w3cos_core::intrinsics::add(&__old")
                && code.contains("Value::string(\"x\")"),
            "compound member assign: {code}"
        );
        assert!(
            code.contains(
                "let __w3cos_prev = w3cos_core::intrinsics::get_property(&__obj, &__key)"
            ) && code.contains("Value::string(\"y\")"),
            "member update: {code}"
        );
        assert!(
            code.contains("return w3cos_core::intrinsics::get_property_checked(&__this.clone()"),
            "this read: {code}"
        );
    }

    #[test]
    fn dynamic_lowering_preserves_prefix_update_result() {
        let stmts = parse_stmts(
            "function bump(ref) { let local = 1; const a = ++local; const b = ++ref.current; return [a, b, local, ref.current]; }",
        );
        let mut ctx = LowerCtx::new_dynamic(vec![]);
        let code = ctx.lower_stmts(&stmts);
        assert!(
            code.contains(
                "let __w3cos_next = w3cos_core::intrinsics::add(&local, &w3cos_core::Value::Number(1.0)); local = __w3cos_next.clone(); __w3cos_next"
            ),
            "prefix local update must evaluate to the incremented value: {code}"
        );
        assert!(
            code.contains("Value::string(\"current\")")
                && code
                    .contains("let __old = w3cos_core::intrinsics::get_property(&__obj, &__key)")
                && code.contains("w3cos_core::intrinsics::add(&__old"),
            "prefix member update must evaluate to the incremented value: {code}"
        );
    }

    #[test]
    fn dynamic_lowering_preserves_postfix_update_result() {
        let stmts = parse_stmts(
            "function bump(ref) { let local = 1; const a = local++; const b = ref.current++; }",
        );
        let mut ctx = LowerCtx::new_dynamic(vec![]);
        let code = ctx.lower_stmts(&stmts);
        assert!(
            code.contains(
                "let __w3cos_prev = local.clone(); local = w3cos_core::intrinsics::add(&local, &w3cos_core::Value::Number(1.0)); __w3cos_prev"
            ),
            "postfix local update must evaluate to the previous value: {code}"
        );
        assert!(
            code.contains("Value::string(\"current\")")
                && code.contains(
                    "let __w3cos_prev = w3cos_core::intrinsics::get_property(&__obj, &__key)"
                )
                && code.contains("w3cos_core::intrinsics::add(&__w3cos_prev"),
            "postfix member update must evaluate to the previous value: {code}"
        );
    }

    #[test]
    fn preserves_quotes_at_string_literal_boundaries() {
        let stmts = parse_stmts(r#"const open = 'class="'; const close = '"done';"#);
        let mut ctx = LowerCtx::new_dynamic(vec![]);
        let code = ctx.lower_stmts(&stmts);
        assert!(
            code.contains(r#"w3cos_core::Value::from("class=\"")"#),
            "trailing quote: {code}"
        );
        assert!(
            code.contains(r#"w3cos_core::Value::from("\"done")"#),
            "leading quote: {code}"
        );
    }
}
