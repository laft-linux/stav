//! Expressions that a host checks and evaluates with the names of a checked
//! program.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use super::decls::{FnSig, Global, GlobalKind};
use super::load::{self, File, Origin, Role};
use super::model::{Read, ReadKind};
use super::totality::Node;
use super::types::{GlobalId, ParamDef, Type, TypeId};
use super::{CheckOptions, Checked, Checker, Cx, FileId, SelfMode, check_loaded};
use crate::ast::{self, Expr};
use crate::call::{Arg, CallOptions, Program, has_data_form};
use crate::diagnostic::{Diagnostic, Diagnostics, FileDiagnostic, Severity};
use crate::edition::Edition;
use crate::lexer::lex_as;
use crate::parser::{Fragment, parse_fragment};
use crate::span::Span;
use crate::token::TokenKind;
use crate::value::Value;
use crate::watch::{Stopped, Watch};

/// The name of the file that an expression is.
const NAME: &str = "<expression>";

/// The place of what is part of an expression but not of its text.
const START: Span = Span { start: 0, end: 0 };

/// The length in bytes up to which a type is written. The text of a type can
/// be exponentially longer than the expression.
const TYPE_LEN: usize = 4096;

/// An expression for [`Checked::with_expression`], with the parameters that
/// it can use.
#[derive(Debug, Clone)]
pub struct Expression {
    text: String,
    params: Vec<(String, String)>,
    expected: Option<String>,
}

impl Expression {
    /// Returns the expression `text`, without parameters.
    pub fn new(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            params: Vec::new(),
            expected: None,
        }
    }

    /// Adds a parameter, whose type is written as in the first entry file of
    /// the program. It hides a declaration of the same name.
    pub fn param(mut self, name: impl Into<String>, ty: impl Into<String>) -> Self {
        self.params.push((name.into(), ty.into()));
        self
    }

    /// Checks the expression against the type `ty`, which is written as in the
    /// first entry file of the program. A variant such as `close` and an empty
    /// `[]` only have a type with one.
    pub fn expect(mut self, ty: impl Into<String>) -> Self {
        self.expected = Some(ty.into());
        self
    }
}

/// The parts of a function type, each as [`CheckedExpression::ty`] writes a
/// type.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct FunctionType {
    /// The types of the parameters.
    pub params: Vec<String>,
    /// The type of the result.
    pub result: String,
}

/// An expression that passed every check, with the program that it uses.
#[derive(Debug)]
pub struct CheckedExpression {
    checked: Checked,
    global: GlobalId,
    ty: String,
    function: Option<FunctionType>,
    types: TypeFiles,
}

/// A checked expression in a program whose top-level bindings are evaluated,
/// ready to be evaluated any number of times.
#[derive(Debug)]
pub struct PreparedExpression {
    program: Program,
    global: GlobalId,
    params: Vec<(String, TypeId)>,
    types: TypeFiles,
}

/// The files of the types that a host gives for an expression, which come
/// after the file of the expression.
#[derive(Debug, Clone)]
struct TypeFiles {
    expression: FileId,
    /// What the type in each file is for.
    places: Vec<String>,
}

impl Checked {
    /// Checks an expression that uses the names of this program: the
    /// declarations and the imports of its first entry file, the prelude, the
    /// built-in functions and the parameters of the expression. A program
    /// without entry files gives the prelude alone. No file is read again.
    ///
    /// The whole program is checked once more, so this takes as long as
    /// [`check`](crate::check) does without its loading.
    ///
    /// # Errors
    ///
    /// Returns the errors in the expression, whose file is `<expression>` with
    /// places that count from the start of its text, or `E0826` without a file
    /// for a parameter or an expected type that is wrong. An expression that
    /// reads a field that the root leaves opaque is `E0619`. The errors of a
    /// program that does not check are returned before, and `E0616` alone when
    /// `opts` stopped the check.
    ///
    /// # Examples
    ///
    /// ```
    /// use stav::{
    ///     CallOptions, CheckOptions, Expression, Host, ImportRoot, Limits, MemoryLoader, RootSpec,
    ///     Value,
    /// };
    ///
    /// let source = "struct Root { gap: Int }\nlet base = 4\ngap = base * 2\n";
    /// let host = Host::new(MemoryLoader::new().with_file("app/main.stav", source));
    /// let root = RootSpec::new("Root", vec!["app/main.stav".into()], vec![ImportRoot::new("app")]);
    /// let checked = stav::check(&host, &root)?;
    ///
    /// let expression = Expression::new("base + len(names)").param("names", "List<Str>");
    /// let expression = checked.with_expression(&expression, &CheckOptions::default())?;
    /// assert_eq!(expression.ty(), "Int");
    ///
    /// let limits = Limits::default();
    /// let prepared = expression.prepare(&limits)?;
    /// let names = Value::List(vec![Value::Str("web".to_owned())]);
    /// let value = prepared.call(&CallOptions::from(&limits), vec![stav::Arg::Value(names)])?;
    /// assert_eq!(value, Value::Int(5));
    /// # Ok::<(), stav::Diagnostics>(())
    /// ```
    pub fn with_expression(
        &self,
        expression: &Expression,
        opts: &CheckOptions<'_>,
    ) -> Result<CheckedExpression, Diagnostics> {
        if let Some(errors) = self.errors() {
            return Err(errors.clone());
        }
        let watch = Watch::new(opts);
        let added = self.added(expression, &watch)?;
        let mut program = self.program.clone();
        let files = TypeFiles {
            expression: FileId::new(program.files.len()),
            places: (0..expression.types().count())
                .map(|index| expression.place(index))
                .collect(),
        };
        program.files.extend(added);
        let host = self.captured_host();
        let mut checked_as = None;
        let checked = check_loaded(
            &host,
            &self.spec,
            program,
            Vec::new(),
            false,
            &watch,
            |checker| checked_as = checker.added_expression(expression, files.expression),
        );
        let checked = checked.map_err(|Stopped| watch.diagnostics())?;
        if let Some(errors) = checked.errors() {
            return Err(files.shown(errors));
        }
        let (global, ty) = checked_as.expect("an expression without errors has a type");
        let types = &checked.types;
        let function = match types.get(types.peel(ty)) {
            Type::Fn(params, result) => Some(FunctionType {
                params: params
                    .iter()
                    .map(|ty| types.render_cut(*ty, TYPE_LEN))
                    .collect(),
                result: types.render_cut(*result, TYPE_LEN),
            }),
            _ => None,
        };
        Ok(CheckedExpression {
            ty: types.render_cut(ty, TYPE_LEN),
            function,
            types: files,
            global,
            checked,
        })
    }

    /// Parses the texts of `expression` into files: first the expression, then
    /// the types of its parameters in order, and last the expected type.
    fn added(&self, expression: &Expression, watch: &Watch<'_>) -> Result<Vec<File>, Diagnostics> {
        let entry = self.program.entries.first();
        let edition = entry.and_then(|&file| self.edition(file));
        let edition = edition.unwrap_or(Edition::FIRST);
        let origin = match entry {
            Some(&file) => self.program.file(file).origin.clone(),
            None => Origin::Host(self.program.files.len()),
        };
        let file = |name: String, text: &str, fragment| {
            let parsed = parse_fragment(text, fragment, edition, watch);
            Ok(File {
                name,
                origin: origin.clone(),
                role: Role::Expression,
                parsed: parsed.map_err(|Stopped| watch.diagnostics())?,
                proposals: Vec::new(),
                imports: Vec::new(),
                includes: BTreeMap::new(),
            })
        };
        if expression.text.len() > self.max_source_len {
            let error = load::too_large(NAME, self.max_source_len);
            return Err(Diagnostics::single(NAME.to_owned(), "", error));
        }
        let mut errors = Vec::new();
        let mut names = BTreeSet::new();
        for (name, _) in &expression.params {
            if name.len() > self.max_source_len {
                let error = load::too_large("the name of a parameter", self.max_source_len);
                errors.push(misused(error.message));
                continue;
            }
            let tokens = lex_as(name, edition);
            let whole = tokens.kinds().first() == Some(&TokenKind::Ident)
                && tokens.span(0).end == name.len();
            if !whole {
                errors.push(misused(format!("`{name}` is no name for a parameter")));
            } else if !names.insert(name) {
                errors.push(misused(format!("the parameter `{name}` is given twice")));
            }
        }
        let mut files = vec![file(
            NAME.to_owned(),
            &expression.text,
            Fragment::Expression,
        )?];
        for (index, ty) in expression.types().enumerate() {
            let name = expression.place(index);
            let refused = match ty.len() > self.max_source_len {
                true => Some(load::too_large("the type", self.max_source_len)),
                false => {
                    files.push(file(format!("<{name}>"), ty, Fragment::Type)?);
                    let parsed = &files[files.len() - 1].parsed;
                    parsed.diagnostics.first().cloned()
                }
            };
            errors.extend(refused.map(|error| mistyped(&name, &error)));
        }
        if !errors.is_empty() {
            return Err(Diagnostics::default().with_items(errors));
        }
        let parsed = &files[0].parsed;
        let mut found = parsed.diagnostics.clone();
        if found.is_empty() {
            found.extend((0..parsed.tree.node_count()).filter_map(|index| {
                let node = parsed.tree.node(index)?;
                let include = ast::Include::cast(node)?;
                let Some(Expr::Str(path)) = include.value() else {
                    return None;
                };
                path.value()?;
                let message = "an expression cannot include a file";
                Some(Diagnostic::error("E0701", node.span(), message))
            }));
        }
        if !found.is_empty() {
            let mut errors = Diagnostics::default();
            let file = Some(errors.add_file(NAME, &expression.text));
            let located = |diagnostic| FileDiagnostic { file, diagnostic };
            return Err(errors.with_items(found.into_iter().map(located)));
        }
        Ok(files)
    }
}

impl Expression {
    /// Returns the texts of the types: those of the parameters, and then the
    /// expected one.
    fn types(&self) -> impl Iterator<Item = &str> {
        let params = self.params.iter().map(|(_, ty)| ty.as_str());
        params.chain(self.expected.as_deref())
    }

    /// Says what the type at `index` is for.
    fn place(&self, index: usize) -> String {
        match self.params.get(index) {
            Some((name, _)) => format!("the type of the parameter `{name}`"),
            None => "the expected type".to_owned(),
        }
    }
}

fn misused(message: String) -> FileDiagnostic {
    FileDiagnostic {
        file: None,
        diagnostic: Diagnostic::error("E0826", START, message),
    }
}

/// Returns the error for a type of the host that has the error `found`.
fn mistyped(place: &str, found: &Diagnostic) -> FileDiagnostic {
    let mut error = misused(format!("{place} is wrong: {}", found.message));
    error.diagnostic.help.clone_from(&found.help);
    error
}

impl TypeFiles {
    /// Returns what the type in `file` is for, or `None` for another file.
    fn place(&self, file: Option<FileId>) -> Option<&str> {
        let index = file?.index().checked_sub(self.expression.index() + 1)?;
        self.places.get(index).map(String::as_str)
    }

    /// Returns the errors of a check, where those in a type have no file.
    fn shown(&self, errors: &Diagnostics) -> Diagnostics {
        let wrong = errors
            .iter()
            .filter(|found| found.diagnostic.severity == Severity::Error);
        let items = wrong.map(|found| match self.place(found.file) {
            Some(place) => mistyped(place, &found.diagnostic),
            None => self.without_types(found.clone()),
        });
        errors.with_items(items.collect::<Vec<_>>())
    }

    /// Writes the labels in the types of `found` as notes, because a host has
    /// no such files.
    fn without_types(&self, mut found: FileDiagnostic) -> FileDiagnostic {
        let labels = std::mem::take(&mut found.diagnostic.labels);
        for label in labels {
            match self.place(label.file.or(found.file)) {
                Some(place) => {
                    let message = &label.message;
                    let message = message.strip_suffix(" here").unwrap_or(message);
                    found.diagnostic.notes.push(format!("{message} in {place}"));
                }
                None => found.diagnostic.labels.push(label),
            }
        }
        found
    }
}

impl<'p> Checker<'p> {
    /// Checks the expression in the file `file`, whose types are in the files
    /// after it, as the body of a function of the first entry file, and returns
    /// that function with the type of the expression. The function has no name
    /// that a scope holds.
    fn added_expression(
        &mut self,
        expression: &Expression,
        file: FileId,
    ) -> Option<(GlobalId, TypeId)> {
        let scope = match self.program.entries.first() {
            Some(entry) => self.scopes[entry.index()].clone(),
            None => Arc::default(),
        };
        self.scopes[file.index()..].fill(scope);
        let g = GlobalId::new(self.globals.len());
        let owner = Some(Node::Global(g));
        let program = self.program;
        let root = program.file(file).parsed.tree.root();
        let body = root.children().find_map(Expr::cast)?;
        // The checks of the types and of the body look up their owner.
        self.globals.push(Global {
            name: NAME.to_owned(),
            file,
            span: START,
            node: body.syntax().index(),
            kind: GlobalKind::Fn(FnSig {
                type_params: Vec::new(),
                params: Arc::default(),
                ty: None,
                ret: TypeId::ERROR,
                body_ret: TypeId::ERROR,
                binds: Vec::new(),
                unchecked: None,
            }),
        });
        let mut types = Vec::new();
        for (index, _) in expression.types().enumerate() {
            let at = FileId::new(file.index() + 1 + index);
            let unit = self.file_unit(at);
            let cx = Cx::new(unit, at, SelfMode::Forbidden("a refinement"), owner);
            let ty = program
                .file(at)
                .parsed
                .tree
                .root()
                .children()
                .find_map(ast::Type::cast)?;
            types.push(self.resolve_local_type(&cx, ty));
        }
        let expected = expression.expected.as_ref().and_then(|_| types.pop());
        let params: Arc<[ParamDef]> = expression
            .params
            .iter()
            .zip(types)
            .map(|((name, _), ty)| ParamDef {
                name: name.clone(),
                span: START,
                ty,
                ty_span: START,
                default: None,
            })
            .collect();

        let unit = self.file_unit(file);
        let mut cx = Cx::new(unit, file, SelfMode::Forbidden("an expression"), owner);
        cx.return_ty = expected;
        let mark = self.begin_definition(&mut cx);
        let binds = self.bind_params(&mut cx, &params);
        let found = self.expr(&mut cx, body, expected);
        let unchecked = self.end_definition(&mut cx, mark);
        if let Some(read) = &unchecked {
            self.opaque_read(read);
        }
        let facts = &self.units[unit.index()].facts;
        let body_ret = facts.expr_type(body.syntax().index()).unwrap_or(found);
        let ret = expected.unwrap_or(found);
        let GlobalKind::Fn(sig) = &mut self.globals[g.index()].kind else {
            unreachable!("an expression is checked as a function");
        };
        sig.params = params;
        sig.ret = ret;
        sig.body_ret = body_ret;
        sig.binds = binds;
        Some((g, ret))
    }

    /// Reports the read of an opaque field in an expression, which has no value
    /// without it.
    fn opaque_read(&mut self, read: &Read) {
        let (s, field) = read.field;
        let def = self.types.structure(s);
        let field = def.fields.get(field).map_or("", |field| &field.name);
        let field = format!("{}.{field}", def.name.show());
        let message = match &read.kind {
            ReadKind::Field => format!("the expression reads the opaque field `{field}`"),
            _ => format!("the expression needs the opaque field `{field}`"),
        };
        let help = format!("write an expression that does not need `{field}`");
        self.error(
            read.file,
            Diagnostic::error("E0619", read.span, message).with_help(help),
        );
    }
}

impl CheckedExpression {
    /// Returns the type of the expression as [`FunctionDyn::params`] writes
    /// one: without its refinements, and a struct or a sum by its name. A type
    /// of more than 4,096 bytes is cut and ends in `...`.
    ///
    /// [`FunctionDyn::params`]: crate::FunctionDyn::params
    pub fn ty(&self) -> &str {
        &self.ty
    }

    /// Returns the parts of the type of the expression when it is a function.
    pub fn function(&self) -> Option<&FunctionType> {
        self.function.as_ref()
    }

    /// Evaluates the top-level bindings of the program, as
    /// [`Checked::prepare`] does.
    ///
    /// # Errors
    ///
    /// Returns `E0412` for an expression whose type has no data form, such as
    /// a function, and the errors of [`Checked::prepare`]. To call a function
    /// that a user names, check `(name)(x)` with a parameter `x`.
    pub fn prepare<'a>(
        self,
        opts: impl Into<CallOptions<'a>>,
    ) -> Result<PreparedExpression, Diagnostics> {
        let Self {
            checked,
            global,
            types,
            ..
        } = self;
        let added = &checked.globals[global.index()];
        let GlobalKind::Fn(sig) = &added.kind else {
            unreachable!("an expression is checked as a function");
        };
        let file = added.file;
        if !has_data_form(&checked, sig.ret) {
            let tree = &checked.program.file(file).parsed.tree;
            let span = tree.node(added.node).map_or(START, |node| node.span());
            let ty = checked.types.show_plain(sig.ret);
            let message = format!("a `Data` value cannot hold `{ty}`");
            let error = FileDiagnostic {
                file: Some(file),
                diagnostic: Diagnostic::error("E0412", span, message)
                    .with_help("functions, parts and capabilities are not data"),
            };
            return Err(checked.diagnostics([error]));
        }
        let params = sig.params.iter();
        let params = params.map(|param| (param.name.clone(), param.ty)).collect();
        Ok(PreparedExpression {
            program: checked.prepare(opts)?,
            global,
            params,
            types,
        })
    }
}

impl PreparedExpression {
    /// Evaluates the expression with `args` for its parameters, under `opts`,
    /// and returns what a function with this body would return.
    ///
    /// # Errors
    ///
    /// Returns `E0824` when an argument does not fit the type of its parameter
    /// or violates it, and the errors of the evaluation.
    pub fn call(&self, opts: &CallOptions<'_>, args: Vec<Arg>) -> Result<Value, Diagnostics> {
        let result = self
            .program
            .call_added(self.global, &self.params, opts, args);
        result.map_err(|errors| {
            let items = errors.iter().map(|found| {
                let mut found = self.types.without_types(found.clone());
                let at = found.file;
                let labels = &mut found.diagnostic.labels;
                labels.retain(|label| {
                    label.span != START || label.file.or(at) != Some(self.types.expression)
                });
                if let Some(place) = self.types.place(at) {
                    let message = &found.diagnostic.message;
                    found.diagnostic.message = format!("{place} is wrong: {message}");
                    found.diagnostic.span = START;
                    found.file = None;
                }
                found
            });
            errors.with_items(items.collect::<Vec<_>>())
        })
    }
}

#[cfg(test)]
#[path = "expression_tests.rs"]
mod tests;
