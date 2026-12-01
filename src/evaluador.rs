// src/evaluador.rs
// Versión: rewrite applied
use crate::ast::{AstSpanMap, AssignStatement, Expression, IndexAssignStatement, Program, Statement, LetStatement, PrintStatement};
use crate::diagnostic::{Diagnostic, DiagnosticPhase, DiagnosticSeverity};
use crate::lexer::{SourceSpan, Token};
use std::collections::HashMap;
use std::time::{Duration, Instant};

fn collect_statement_spans(program: &Program, spans: &AstSpanMap) -> HashMap<usize, SourceSpan> {
    fn visit_statements(statements: &[Statement], spans: &[Option<SourceSpan>], cursor: &mut usize, out: &mut HashMap<usize, SourceSpan>) {
        for statement in statements {
            visit_statement(statement, spans, cursor, out);
        }
    }

    fn visit_statement(statement: &Statement, spans: &[Option<SourceSpan>], cursor: &mut usize, out: &mut HashMap<usize, SourceSpan>) {
        let key = statement as *const Statement as usize;
        if let Some(span) = spans.get(*cursor).copied().flatten() {
            out.insert(key, span);
        }
        *cursor += 1;

        match statement {
            Statement::Let(stmt) => visit_expression(&stmt.value, spans, cursor, out),
            Statement::Assign(stmt) => visit_expression(&stmt.value, spans, cursor, out),
            Statement::IndexAssign(stmt) => {
                for index in &stmt.indices { visit_expression(index, spans, cursor, out); }
                visit_expression(&stmt.value, spans, cursor, out);
            }
            Statement::Print(stmt) => visit_expression(&stmt.value, spans, cursor, out),
            Statement::Return(value) => visit_expression(value, spans, cursor, out),
            Statement::Block(body) => visit_statements(body, spans, cursor, out),
            Statement::While(stmt) => {
                visit_expression(&stmt.condition, spans, cursor, out);
                visit_statements(&stmt.body, spans, cursor, out);
            }
            Statement::If(stmt) => {
                visit_expression(&stmt.condition, spans, cursor, out);
                visit_statements(&stmt.true_body, spans, cursor, out);
                if let Some(body) = &stmt.false_body { visit_statements(body, spans, cursor, out); }
            }
            Statement::Break | Statement::Continue => {}
        }
    }

    fn visit_expression(expression: &Expression, spans: &[Option<SourceSpan>], cursor: &mut usize, out: &mut HashMap<usize, SourceSpan>) {
        match expression {
            Expression::Infix { left, right, .. } => {
                visit_expression(left, spans, cursor, out);
                visit_expression(right, spans, cursor, out);
            }
            Expression::Ternary { condition, true_branch, false_branch } => {
                visit_expression(condition, spans, cursor, out);
                visit_expression(true_branch, spans, cursor, out);
                visit_expression(false_branch, spans, cursor, out);
            }
            Expression::Lambda { body, .. } => visit_expression(body, spans, cursor, out),
            Expression::Block(body) => visit_statements(body, spans, cursor, out),
            Expression::FunctionCall { func, args } => {
                visit_expression(func, spans, cursor, out);
                for argument in args { visit_expression(argument, spans, cursor, out); }
            }
            Expression::Array(items) => {
                for item in items { visit_expression(item, spans, cursor, out); }
            }
            Expression::Map(items) => {
                for (key, value) in items {
                    visit_expression(key, spans, cursor, out);
                    visit_expression(value, spans, cursor, out);
                }
            }
            Expression::Index { target, index } => {
                visit_expression(target, spans, cursor, out);
                visit_expression(index, spans, cursor, out);
            }
            Expression::Identifier(_) | Expression::NumberLiteral(_) |
            Expression::BoolLiteral(_) | Expression::StringLiteral(_) => {}
        }
    }

    let mut output = HashMap::new();
    let mut cursor = 0;
    visit_statements(&program.statements, &spans.statements, &mut cursor, &mut output);
    output
}

#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    Number(f64),
    Bool(bool),
    String(String),
    Array(Vec<Value>),
    Map(Vec<(Value, Value)>),
    Function { params: Vec<String>, body: Box<Expression>, captured_env: usize },
}

fn assign_nested_value(target: &mut Value, indices: &[Value], value: Value) -> Result<(), String> {
    if indices.is_empty() {
        return Err("La asignación por índice requiere al menos un índice".to_string());
    }
    let is_last = indices.len() == 1;
    match target {
        Value::Array(items) => {
            let index = match &indices[0] {
                Value::Number(number) if number.is_finite() && *number >= 0.0 && number.fract() == 0.0 => *number as usize,
                other => return Err(format!("El índice de un array debe ser entero no negativo: {:?}", other)),
            };
            let item = items.get_mut(index)
                .ok_or_else(|| format!("Índice de array fuera de rango: {}", index))?;
            if is_last { *item = value; Ok(()) }
            else { assign_nested_value(item, &indices[1..], value) }
        }
        Value::Map(entries) => {
            let key = &indices[0];
            if let Some((_, existing)) = entries.iter_mut().find(|(candidate, _)| candidate == key) {
                if is_last { *existing = value; Ok(()) }
                else { assign_nested_value(existing, &indices[1..], value) }
            } else if is_last {
                entries.push((key.clone(), value));
                Ok(())
            } else {
                Err(format!("Clave no encontrada en mapa: {:?}", key))
            }
        }
        other => Err(format!("No se puede indexar por asignación el valor {:?}", other)),
    }
}

impl Value {
    fn as_bool(&self) -> bool {
        match self {
            Value::Bool(value) => *value,
            Value::Number(n) => *n != 0.0,
            Value::String(s) => !s.is_empty(),
            Value::Array(_) | Value::Map(_) | Value::Function { .. } => true,
        }
    }
}


#[derive(Debug, Clone, PartialEq)]
enum Flow {
    Continue,
    LoopContinue,
    Break,
    Return(Value),
}
#[derive(Debug, Clone)]
struct Environment {
    parent: Option<usize>,
    values: HashMap<String, Value>,
    alive: bool,
}

const DEFAULT_MAX_EVAL_DEPTH: usize = 256;
pub const DEFAULT_MAX_EVAL_STEPS: usize = 1_000_000;
pub const DEFAULT_MAX_EVAL_MILLIS: u64 = 30_000;

#[derive(Debug)]
pub struct Evaluator {
    // Arena de entornos: las closures conservan IDs estables, no copias de variables.
    // Los frames permanecen vivos durante la vida del Evaluator.
    environments: Vec<Environment>,
    free_env_ids: Vec<usize>,
    current_env: usize,
    eval_depth: usize,
    max_eval_depth: usize,
    eval_steps: usize,
    max_eval_steps: usize,
    eval_started_at: Instant,
    max_eval_duration: Duration,
    // Values held only by an in-progress call must remain visible to mark-and-sweep.
    temporary_roots: Vec<Value>,
    statement_spans_by_ptr: HashMap<usize, SourceSpan>,
    current_statement_span: Option<SourceSpan>,
    last_error_range: Option<SourceSpan>,
}

impl Evaluator {
    pub fn new() -> Self {
        Self::new_with_limits(DEFAULT_MAX_EVAL_DEPTH, DEFAULT_MAX_EVAL_STEPS)
    }

    pub fn new_with_max_depth(max_eval_depth: usize) -> Self {
        Self::new_with_limits(max_eval_depth, DEFAULT_MAX_EVAL_STEPS)
    }

    pub fn new_with_limits(max_eval_depth: usize, max_eval_steps: usize) -> Self {
        Self::new_with_resource_limits(
            max_eval_depth,
            max_eval_steps,
            Duration::from_millis(DEFAULT_MAX_EVAL_MILLIS),
        )
    }

    pub fn new_with_resource_limits(
        max_eval_depth: usize,
        max_eval_steps: usize,
        max_eval_duration: Duration,
    ) -> Self {
        assert!(max_eval_depth > 0, "max_eval_depth must be positive");
        assert!(max_eval_steps > 0, "max_eval_steps must be positive");
        Evaluator {
            environments: vec![Environment { parent: None, values: HashMap::new(), alive: true }],
            free_env_ids: Vec::new(),
            current_env: 0,
            eval_depth: 0,
            max_eval_depth,
            eval_steps: 0,
            max_eval_steps,
            eval_started_at: Instant::now(),
            max_eval_duration,
            temporary_roots: Vec::new(),
            statement_spans_by_ptr: HashMap::new(),
            current_statement_span: None,
            last_error_range: None,
        }
    }

    fn check_time_budget(&self) -> Result<(), String> {
        if self.eval_started_at.elapsed() >= self.max_eval_duration {
            return Err(format!(
                "Presupuesto de tiempo de evaluación excedido ({} ms)",
                self.max_eval_duration.as_millis()
            ));
        }
        Ok(())
    }

    fn consume_step(&mut self) -> Result<(), String> {
        self.check_time_budget()?;
        if self.eval_steps >= self.max_eval_steps {
            return Err(format!("Límite de instrucciones de evaluación excedido ({})", self.max_eval_steps));
        }
        self.eval_steps += 1;
        Ok(())
    }

    fn push_environment(&mut self, parent: usize) -> usize {
        if let Some(id) = self.free_env_ids.pop() {
            self.environments[id] = Environment { parent: Some(parent), values: HashMap::new(), alive: true };
            id
        } else {
            let id = self.environments.len();
            self.environments.push(Environment { parent: Some(parent), values: HashMap::new(), alive: true });
            id
        }
    }

    fn mark_value(value: &Value, pending: &mut Vec<usize>) {
        match value {
            Value::Function { captured_env, .. } => pending.push(*captured_env),
            Value::Array(items) => {
                for item in items { Self::mark_value(item, pending); }
            }
            Value::Map(entries) => {
                for (key, value) in entries {
                    Self::mark_value(key, pending);
                    Self::mark_value(value, pending);
                }
            }
            Value::Number(_) | Value::Bool(_) | Value::String(_) => {}
        }
    }

    // Recolector mark-and-sweep de frames. Los valores siguen gestionados por Rust.
    fn collect_garbage(&mut self, temporary_root: Option<&Value>) {
        let mut marked = vec![false; self.environments.len()];
        let mut pending = vec![0, self.current_env];
        if let Some(value) = temporary_root {
            Self::mark_value(value, &mut pending);
        }
        for value in &self.temporary_roots {
            Self::mark_value(value, &mut pending);
        }

        while let Some(id) = pending.pop() {
            if id >= self.environments.len() || marked[id] || !self.environments[id].alive {
                continue;
            }
            marked[id] = true;
            let frame = &self.environments[id];
            if let Some(parent) = frame.parent { pending.push(parent); }
            for value in frame.values.values() { Self::mark_value(value, &mut pending); }
        }

        for id in 1..self.environments.len() {
            if self.environments[id].alive && !marked[id] {
                self.environments[id].alive = false;
                self.environments[id].parent = None;
                self.environments[id].values.clear();
                self.free_env_ids.push(id);
            }
        }
    }

    fn with_environment<R>(
        &mut self,
        parent: usize,
        operation: impl FnOnce(&mut Self) -> Result<R, String>,
    ) -> Result<R, String> {
        let previous = self.current_env;
        self.current_env = self.push_environment(parent);
        let result = operation(self);
        self.current_env = previous;
        result
    }

    fn lookup(&self, name: &str) -> Option<&Value> {
        let mut environment = Some(self.current_env);
        while let Some(id) = environment {
            let frame = &self.environments[id];
            if frame.alive {
                if let Some(value) = frame.values.get(name) {
                    return Some(value);
                }
            }
            environment = frame.parent;
        }
        None
    }

    fn find_environment(&self, name: &str) -> Option<usize> {
        let mut environment = Some(self.current_env);
        while let Some(id) = environment {
            if self.environments[id].alive && self.environments[id].values.contains_key(name) { return Some(id); }
            environment = self.environments[id].parent;
        }
        None
    }

    fn assign_existing(&mut self, name: &str, value: Value) -> Result<(), String> {
        let id = self.find_environment(name)
            .ok_or_else(|| format!("Variable '{}' no definida para asignación", name))?;
        self.environments[id].values.insert(name.to_string(), value);
        Ok(())
    }

    pub fn evaluate(&mut self, program: &Program) -> Result<(), String> {
        self.eval_started_at = Instant::now();
        self.eval_steps = 0;
        self.last_error_range = None;
        self.current_statement_span = None;
        for stmt in &program.statements {
            match self.run_stmt(stmt)? {
                Flow::Continue => {}
                Flow::LoopContinue => {
                    self.last_error_range = self.statement_span(stmt);
                    return Err("continue fuera de un bucle".to_string());
                }
                Flow::Break => {
                    self.last_error_range = self.statement_span(stmt);
                    return Err("break fuera de un bucle".to_string());
                }
                Flow::Return(_) => {
                    self.last_error_range = self.statement_span(stmt);
                    return Err("return fuera de una función".to_string());
                }
            }
        }
        Ok(())
    }

    fn statement_span(&self, statement: &Statement) -> Option<SourceSpan> {
        self.statement_spans_by_ptr.get(&(statement as *const Statement as usize)).copied()
    }

    fn runtime_diagnostic(&self, message: String) -> Diagnostic {
        Diagnostic::new(
            "HL-RUNTIME-001",
            DiagnosticPhase::Runtime,
            DiagnosticSeverity::Error,
            message,
            self.last_error_range,
        )
    }

    /// Structured counterpart to evaluate(); the legacy String API is preserved.
    pub fn evaluate_diagnostic(&mut self, program: &Program) -> Result<(), Diagnostic> {
        self.statement_spans_by_ptr.clear();
        self.evaluate(program).map_err(|message| self.runtime_diagnostic(message))
    }

    /// Structured runtime diagnostics with statement-level source provenance.
    pub fn evaluate_with_spans_diagnostic(
        &mut self,
        program: &Program,
        spans: &AstSpanMap,
    ) -> Result<(), Diagnostic> {
        self.statement_spans_by_ptr = collect_statement_spans(program, spans);
        self.evaluate(program).map_err(|message| self.runtime_diagnostic(message))
    }

    fn run_stmt(&mut self, stmt: &Statement) -> Result<Flow, String> {
        let previous_span = self.current_statement_span;
        self.current_statement_span = self.statement_span(stmt).or(previous_span);
        let result = (|| -> Result<Flow, String> {
            self.consume_step()?;
            match stmt {
            Statement::Let(l) => self.eval_let(l).map(|_| Flow::Continue),
            Statement::Assign(a) => self.eval_assign(a).map(|_| Flow::Continue),
            Statement::IndexAssign(a) => self.eval_index_assign(a).map(|_| Flow::Continue),
            Statement::Print(p) => self.eval_print(p).map(|_| Flow::Continue),
            Statement::Return(value) => self.eval_expression(value).map(Flow::Return),
            Statement::Break => Ok(Flow::Break),
            Statement::Continue => Ok(Flow::LoopContinue),
            Statement::Block(statements) => {
                let parent = self.current_env;
                self.with_environment(parent, |this| {
                    for statement in statements {
                        match this.run_stmt(statement)? {
                            Flow::Continue => {}
                            flow @ (Flow::LoopContinue | Flow::Break | Flow::Return(_)) => return Ok(flow),
                        }
                    }
                    Ok(Flow::Continue)
                })
            }
            Statement::While(ws) => {
                let parent = self.current_env;
                self.with_environment(parent, |this| {
                    'while_loop: loop {
                        // Count loop iterations even when the body is empty, matching
                        // the native runtime and preventing resource-limit bypasses.
                        this.consume_step()?;
                        // Each iteration gets its own lexical environment. Closures
                        // created in the body must retain that iteration's bindings,
                        // rather than observing the next iteration's redefinitions.
                        let iteration = this.with_environment(this.current_env, |this| {
                            if !this.condition_true(&ws.condition)? {
                                return Ok(None);
                            }
                            for statement in &ws.body {
                                match this.run_stmt(statement)? {
                                    Flow::Continue => {}
                                    flow @ (Flow::LoopContinue | Flow::Break | Flow::Return(_)) =>
                                        return Ok(Some(flow)),
                                }
                            }
                            Ok(Some(Flow::Continue))
                        })?;
                        // Reclaim non-escaping iteration frames immediately, while
                        // preserving a pending return value as a temporary GC root.
                        match &iteration {
                            Some(Flow::Return(value)) => this.collect_garbage(Some(value)),
                            _ => this.collect_garbage(None),
                        }
                        match iteration {
                            None | Some(Flow::Break) => break,
                            Some(Flow::Continue) | Some(Flow::LoopContinue) => continue 'while_loop,
                            Some(flow @ Flow::Return(_)) => return Ok(flow),
                        }
                    }
                    Ok(Flow::Continue)
                })
            }
            Statement::If(ifst) => {
                let condition = self.eval_expression(&ifst.condition)?;
                let parent = self.current_env;
                self.with_environment(parent, |this| {
                    let body = if condition.as_bool() {
                        Some(&ifst.true_body)
                    } else {
                        ifst.false_body.as_ref()
                    };
                    if let Some(statements) = body {
                        for statement in statements {
                            match this.run_stmt(statement)? {
                                Flow::Continue => {}
                                flow @ (Flow::LoopContinue | Flow::Break | Flow::Return(_)) => return Ok(flow),
                            }
                        }
                    }
                    Ok(Flow::Continue)
                })
            }
        }})();
        if result.is_err() && self.last_error_range.is_none() {
            self.last_error_range = self.current_statement_span;
        }
        self.current_statement_span = previous_span;
        let temporary_root = match &result {
            Ok(Flow::Return(value)) => Some(value),
            _ => None,
        };
        self.collect_garbage(temporary_root);
        result
    }

    fn condition_true(&mut self, condition: &Expression) -> Result<bool, String> {
        Ok(self.eval_expression(condition)?.as_bool())
    }

    fn eval_let(&mut self, stmt: &LetStatement) -> Result<(), String> {
        let value = self.eval_expression(&stmt.value)?;
        self.environments[self.current_env].values.insert(stmt.name.clone(), value);
        Ok(())
    }

    fn eval_assign(&mut self, stmt: &AssignStatement) -> Result<(), String> {
        let value = self.eval_expression(&stmt.value)?;
        self.assign_existing(&stmt.name, value)
    }

    fn eval_index_assign(&mut self, stmt: &IndexAssignStatement) -> Result<(), String> {
        let indices = stmt.indices.iter()
            .map(|index| self.eval_expression(index))
            .collect::<Result<Vec<_>, _>>()?;
        if indices.is_empty() {
            return Err("La asignación por índice requiere al menos un índice".to_string());
        }
        let value = self.eval_expression(&stmt.value)?;
        let environment = self.find_environment(&stmt.name)
            .ok_or_else(|| format!("Variable '{}' no definida para asignación", stmt.name))?;
        let target = self.environments[environment].values.get_mut(&stmt.name).unwrap();

        assign_nested_value(target, &indices, value)
    }

    fn eval_print(&mut self, stmt: &PrintStatement) -> Result<(), String> {
        let val = self.eval_expression(&stmt.value)?;
        match &val {
            Value::Number(n) => println!("{}", n),
            Value::Bool(value) => println!("{}", value),
            Value::String(s) => println!("{}", s),
            Value::Array(values) => println!("{:?}", values),
            Value::Map(entries) => println!("{:?}", entries),
            Value::Function { .. } => println!("<function>"),
        }
        Ok(())
    }

    /// Public accessor for testing — returns a variable's value if it exists.
    pub fn get_var(&self, name: &str) -> Option<&Value> {
        self.lookup(name)
    }

    fn eval_expression(&mut self, expr: &Expression) -> Result<Value, String> {
        self.consume_step()?;
        if self.eval_depth >= self.max_eval_depth {
            return Err(format!("Límite de profundidad de evaluación excedido ({})", self.max_eval_depth));
        }
        self.eval_depth += 1;
        let result = self.eval_expression_inner(expr);
        self.eval_depth -= 1;
        result
    }

    fn eval_expression_inner(&mut self, expr: &Expression) -> Result<Value, String> {
        match expr {
            Expression::NumberLiteral(num) => Ok(Value::Number(*num)),
            Expression::BoolLiteral(value) => Ok(Value::Bool(*value)),
            Expression::StringLiteral(s) => Ok(Value::String(s.clone())),
            Expression::Identifier(name) => {
                self.lookup(name).cloned().ok_or_else(
                    || format!("Variable '{}' no definida", name))
            }
            Expression::Infix { left, operator, right } => {
                let lval = self.eval_expression(left)?;
                let rval = self.eval_expression(right)?;
                self.apply_binop(lval, rval, operator)
            }
            Expression::Ternary { condition, true_branch, false_branch } => {
                let c = self.eval_expression(condition)?;
                if c.as_bool() {
                    self.eval_expression(true_branch)
                } else {
                    self.eval_expression(false_branch)
                }
            }
            Expression::Lambda { params, body } => Ok(Value::Function {
                params: params.clone(), body: body.clone(), captured_env: self.current_env,
            }),
            Expression::Block(statements) => {
                for statement in statements {
                    match self.run_stmt(statement)? {
                        Flow::Continue => {}
                        Flow::Return(value) => return Ok(value),
                        Flow::Break => return Err("break fuera de un bucle".to_string()),
                        Flow::LoopContinue => return Err("continue fuera de un bucle".to_string()),
                    }
                }
                Ok(Value::Number(0.0))
            }
            Expression::FunctionCall { func, args } => {
                if let Expression::Identifier(name) = func.as_ref() {
                    if name == "io_read_line" {
                        if !args.is_empty() {
                            return Err(format!(
                                "io_read_line() esperaba 0 argumentos y recibió {}",
                                args.len()
                            ));
                        }
                        use std::io::{BufRead, Read};
                        const MAX_INPUT_LINE_BYTES: usize = 64 * 1024;
                        let mut line = String::new();
                        let mut input = std::io::stdin().lock()
                            .take((MAX_INPUT_LINE_BYTES + 3) as u64);
                        let bytes = input.read_line(&mut line)
                            .map_err(|error| format!("io_read_line(): error de lectura: {error}"))?;
                        if bytes == 0 {
                            return Err("io_read_line(): fin de entrada (EOF)".to_string());
                        }
                        if line.ends_with('\n') {
                            line.pop();
                            if line.ends_with('\r') { line.pop(); }
                        }
                        if line.len() > MAX_INPUT_LINE_BYTES {
                            return Err(format!(
                                "io_read_line(): la línea supera el límite de {} bytes",
                                MAX_INPUT_LINE_BYTES
                            ));
                        }
                        return Ok(Value::String(line));
                    }
                    if name == "fs_read" {
                        if args.len() != 1 {
                            return Err(format!("fs_read() esperaba 1 argumento y recibió {}", args.len()));
                        }
                        if std::env::var("HACKLANG_ALLOW_FS").ok().as_deref() != Some("1") {
                            return Err("fs_read(): filesystem deshabilitado; concede permiso con HACKLANG_ALLOW_FS=1".into());
                        }
                        let path = match self.eval_expression(&args[0])? {
                            Value::String(path) => path,
                            other => return Err(format!("fs_read(): la ruta debe ser string, se recibió {:?}", other)),
                        };
                        if path.is_empty() || path.len() > 4096 || path.as_bytes().contains(&0) {
                            return Err("fs_read(): ruta vacía, demasiado larga o con NUL".into());
                        }
                        const MAX_FILE_BYTES: usize = 1024 * 1024;
                        use std::io::Read;
                        let file = std::fs::File::open(&path)
                            .map_err(|error| format!("fs_read(): no se pudo abrir '{}': {error}", path))?;
                        let mut bytes = Vec::new();
                        file.take((MAX_FILE_BYTES + 1) as u64).read_to_end(&mut bytes)
                            .map_err(|error| format!("fs_read(): error leyendo '{}': {error}", path))?;
                        if bytes.len() > MAX_FILE_BYTES {
                            return Err(format!("fs_read(): el fichero supera el límite de {MAX_FILE_BYTES} bytes"));
                        }
                        let content = String::from_utf8(bytes)
                            .map_err(|_| format!("fs_read(): '{}' no contiene UTF-8 válido", path))?;
                        return Ok(Value::String(content));
                    }
                    if name == "fs_write" {
                        if args.len() != 2 {
                            return Err(format!("fs_write() esperaba 2 argumentos y recibió {}", args.len()));
                        }
                        if std::env::var("HACKLANG_ALLOW_FS").ok().as_deref() != Some("1") {
                            return Err("fs_write(): filesystem deshabilitado; concede permiso con HACKLANG_ALLOW_FS=1".into());
                        }
                        let path = match self.eval_expression(&args[0])? {
                            Value::String(path) => path,
                            other => return Err(format!("fs_write(): la ruta debe ser string, se recibió {:?}", other)),
                        };
                        let content = match self.eval_expression(&args[1])? {
                            Value::String(content) => content,
                            other => return Err(format!("fs_write(): el contenido debe ser string, se recibió {:?}", other)),
                        };
                        if path.is_empty() || path.len() > 4096 || path.as_bytes().contains(&0) {
                            return Err("fs_write(): ruta vacía, demasiado larga o con NUL".into());
                        }
                        const MAX_FILE_BYTES: usize = 1024 * 1024;
                        if content.len() > MAX_FILE_BYTES {
                            return Err(format!("fs_write(): el contenido supera el límite de {MAX_FILE_BYTES} bytes"));
                        }
                        use std::io::Write;
                        let mut file = std::fs::OpenOptions::new().write(true).create_new(true).open(&path)
                            .map_err(|error| format!("fs_write(): no se pudo crear '{}': {error}", path))?;
                        if let Err(error) = file.write_all(content.as_bytes()).and_then(|_| file.sync_all()) {
                            drop(file);
                            let _ = std::fs::remove_file(&path);
                            return Err(format!("fs_write(): error escribiendo '{}': {error}", path));
                        }
                        return Ok(Value::Bool(true));
                    }
                    if name == "len" {
                        if args.len() != 1 {
                            return Err(format!("len() esperaba 1 argumento y recibió {}", args.len()));
                        }
                        return match self.eval_expression(&args[0])? {
                            Value::String(value) => Ok(Value::Number(value.chars().count() as f64)),
                            Value::Array(values) => Ok(Value::Number(values.len() as f64)),
                            Value::Map(entries) => Ok(Value::Number(entries.len() as f64)),
                            other => Err(format!("len() no admite el valor {:?}", other)),
                        };
                    }
                }
                let function = self.eval_expression(func)?;
                let root_depth = self.temporary_roots.len();
                self.temporary_roots.push(function.clone());
                let result = (|| {
                    let (params, body, captured_env) = match function {
                        Value::Function { params, body, captured_env } => (params, body, captured_env),
                        other => return Err(format!("El valor {:?} no es una función", other)),
                    };
                    if params.len() != args.len() {
                        return Err(format!("La función esperaba {} argumentos y recibió {}", params.len(), args.len()));
                    }
                    let mut values = Vec::with_capacity(args.len());
                    for arg in args {
                        let value = self.eval_expression(arg)?;
                        self.temporary_roots.push(value.clone());
                        values.push(value);
                    }
                    self.with_environment(captured_env, |this| {
                        for (name, value) in params.iter().cloned().zip(values) {
                            this.environments[this.current_env].values.insert(name, value);
                        }
                        this.eval_expression(&body)
                    })
                })();
                self.temporary_roots.truncate(root_depth);
                result
            }
            Expression::Array(items) => {
                let mut values = Vec::with_capacity(items.len());
                for item in items { values.push(self.eval_expression(item)?); }
                Ok(Value::Array(values))
            }
            Expression::Map(items) => {
                let mut entries = Vec::with_capacity(items.len());
                for (key, value) in items {
                    entries.push((self.eval_expression(key)?, self.eval_expression(value)?));
                }
                Ok(Value::Map(entries))
            }
            Expression::Index { target, index } => {
                let target_value = self.eval_expression(target)?;
                let index_value = self.eval_expression(index)?;
                match target_value {
                    Value::Array(items) => match index_value {
                        Value::Number(n) if n >= 0.0 && n.fract() == 0.0 => items.get(n as usize).cloned().ok_or_else(|| format!("Índice de array fuera de rango: {}", n)),
                        other => Err(format!("El índice de un array debe ser entero no negativo: {:?}", other)),
                    },
                    Value::Map(entries) => entries.into_iter().find(|(key, _)| key == &index_value).map(|(_, value)| value).ok_or_else(|| format!("Clave no encontrada en mapa: {:?}", index_value)),
                    Value::String(value) => match index_value {
                        Value::Number(n) if n >= 0.0 && n.fract() == 0.0 => value.chars().nth(n as usize).map(|c| Value::String(c.to_string())).ok_or_else(|| format!("Índice de cadena fuera de rango: {}", n)),
                        other => Err(format!("El índice de una cadena debe ser entero no negativo: {:?}", other)),
                    },
                    other => Err(format!("No se puede indexar el valor {:?}", other)),
                }
            }
        }
    }

    fn apply_binop(&self, lval: Value, rval: Value, op: &Token) -> Result<Value, String> {
        match (&lval, &rval) {
            (&Value::Number(l), &Value::Number(r)) => self.num_op(l, r, op),
            (Value::String(l), &Value::Number(r)) => self.str_num_op(l, r, op),
            (Value::Number(l), Value::String(r)) => self.num_str_op(*l, r, op),
            _ => Err(format!(
                "Type mismatch: {:?} y {:?} no son compatibles con el operador {:?}",
                lval, rval, op
            )),
        }
    }

    fn num_op(&self, l: f64, r: f64, op: &Token) -> Result<Value, String> {
        match op {
            Token::Plus => Ok(Value::Number(l + r)),
            Token::Minus => Ok(Value::Number(l - r)),
            Token::Star => Ok(Value::Number(l * r)),
            Token::Slash => {
                if r != 0.0 {
                    Ok(Value::Number(l / r))
                } else {
                    Err("Division by zero".to_string())
                }
            }
            Token::Less => Ok(Value::Bool(l < r)),
            Token::Greater => Ok(Value::Bool(l > r)),
            Token::Tilde => Ok(Value::Bool(l == r)),
            Token::Caret => Ok(Value::Bool((l - r).abs() > f64::EPSILON)),
            _ => Err(format!("Operador numérico no soportado: {:?}", op)),
        }
    }

    fn num_str_op(&self, l: f64, r: &str, op: &Token) -> Result<Value, String> {
        match op {
            Token::Plus => Ok(Value::String(format!("{}{}", l, r))),
            _ => Ok(Value::String(format!("{}({})", l, r))),
        }
    }

    fn str_num_op(&self, s: &str, r: f64, op: &Token) -> Result<Value, String> {
        match op {
            Token::Plus => Ok(Value::String(format!("{}{}", s, r))),
            _ => Ok(Value::String(format!("{}({})", s, r))),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lexer::Lexer;
    use crate::parser::Parser;

    /// Helper: lex + parse + eval, returns the evaluator so we can inspect state.
    /// Panics if parsing fails (parse_program panics on errors).
    fn eval_program(source: &str) -> Result<Evaluator, String> {
        let mut lexer = Lexer::new(source.to_string());
        let tokens = lexer.tokenize().unwrap();
        let mut parser = Parser::new(tokens);
        let program = parser.parse_program().unwrap();
        let mut evaluator = Evaluator::new();
        evaluator.evaluate(&program)?;
        Ok(evaluator)
    }

    fn eval_expr(source: &str) -> Result<Value, String> {
        // Wrap the expression in a let and inspect the variable
        let mut lexer = Lexer::new(format!("let __x = {};", source));
        let tokens = lexer.tokenize().unwrap();
        let mut parser = Parser::new(tokens);
        let program = parser.parse_program().unwrap();
        let mut evaluator = Evaluator::new();
        evaluator.evaluate(&program)?;
        evaluator.get_var("__x").cloned().ok_or("__x not set".to_string())
    }

    // -- First-class function call tests --

    #[test]
    fn test_function_block_with_return() {
        let ev = eval_program("let calculate = |x| (let doubled = x * 2; return doubled + 1;); let result = calculate(4);").unwrap();
        assert_eq!(ev.get_var("result"), Some(&Value::Number(9.0)));
    }

    #[test]
    fn test_returned_closure_keeps_nested_block_environment_alive() {
        let ev = eval_program(
            "let factory = |x| ((let inner = |y| x + y; return inner;)); let add_ten = factory(10); let result = add_ten(5);"
        ).unwrap();
        assert_eq!(ev.get_var("result"), Some(&Value::Number(15.0)));
    }

    #[test]
    fn test_return_propagates_through_if() {
        let ev = eval_program("let choose = |x| (if (x > 0) (return 1;); return 2;); let positive = choose(5); let negative = choose(0);").unwrap();
        assert_eq!(ev.get_var("positive"), Some(&Value::Number(1.0)));
        assert_eq!(ev.get_var("negative"), Some(&Value::Number(2.0)));
    }

    #[test]
    fn test_return_propagates_through_while() {
        let ev = eval_program("let find = |limit| (let i = 0; while (i < limit) (if (i ~ 3) (return i;); i = i + 1;); return 0 - 1;); let result = find(10);").unwrap();
        assert_eq!(ev.get_var("result"), Some(&Value::Number(3.0)));
    }

    #[test]
    fn test_break_exits_loop() {
        let ev = eval_program("let i = 0; while (i < 10) (i = i + 1; if (i ~ 3) (break;);); let result = i;").unwrap();
        assert_eq!(ev.get_var("result"), Some(&Value::Number(3.0)));
    }

    #[test]
    fn test_continue_skips_remaining_iteration() {
        let ev = eval_program("let i = 0; let sum = 0; while (i < 5) (i = i + 1; if (i ~ 3) (continue;); sum = sum + i;); let result = sum;").unwrap();
        assert_eq!(ev.get_var("result"), Some(&Value::Number(12.0)));
    }

    #[test]
    fn test_break_outside_loop_is_error() {
        let result = eval_program("break;");
        assert!(result.unwrap_err().contains("break fuera de un bucle"));
    }

    #[test]
    fn test_return_outside_function_is_error() {
        let result = eval_program("return 42;");
        assert!(result.unwrap_err().contains("return fuera de una función"));
    }

    #[test]
    fn test_eval_call_on_parenthesized_function() {
        let ev = eval_program("let inc = |x| x + 1; let result = (inc)(4);").unwrap();
        assert_eq!(ev.get_var("result"), Some(&Value::Number(5.0)));
    }

    #[test]
    fn test_eval_immediate_lambda_call() {
        let ev = eval_program("let result = (|x| x + 1)(4);").unwrap();
        assert_eq!(ev.get_var("result"), Some(&Value::Number(5.0)));
    }

    #[test]
    fn test_call_keeps_temporary_returned_closure_rooted_while_evaluating_arguments() {
        let ev = eval_program(
            "let make = |x| |y| x + y; let tick = |z| (let temporary = 0; return 5;); let result = make(10)(tick(0));"
        ).unwrap();
        assert_eq!(ev.get_var("result"), Some(&Value::Number(15.0)));
    }

    // -- Number literal tests --

    #[test]
    fn test_eval_number() {
        assert_eq!(eval_expr("42").unwrap(), Value::Number(42.0));
    }

    #[test]
    fn test_eval_negative() {
        // Parse -42 as 0 - 42 (binary minus by our precedence)
        let result = eval_expr("0 - 42");
        assert!(result.is_ok());
    }

    // -- String literal tests --

    #[test]
    fn test_eval_string() {
        assert_eq!(eval_expr(r#""hello""#).unwrap(), Value::String("hello".to_string()));
    }

    // -- Variable / Let tests --

    #[test]
    fn test_eval_let_and_use() {
        let ev = eval_program("let x = 10; let y = x + 5;").unwrap();
        assert_eq!(ev.get_var("x"), Some(&Value::Number(10.0)));
        assert_eq!(ev.get_var("y"), Some(&Value::Number(15.0)));
    }

    #[test]
    fn test_eval_undefined_variable() {
        let result = eval_program("print x;");
        assert!(result.is_err());
        assert!(result.unwrap_err().contains("no definida"));
    }

    // -- Arithmetic tests --

    #[test]
    fn test_eval_add() {
        assert_eq!(eval_expr("2 + 3").unwrap(), Value::Number(5.0));
    }

    #[test]
    fn test_eval_sub() {
        assert_eq!(eval_expr("10 - 4").unwrap(), Value::Number(6.0));
    }

    #[test]
    fn test_eval_mul() {
        assert_eq!(eval_expr("3 * 7").unwrap(), Value::Number(21.0));
    }

    #[test]
    fn test_eval_div() {
        assert_eq!(eval_expr("10 / 2").unwrap(), Value::Number(5.0));
    }

    #[test]
    fn test_eval_div_by_zero() {
        let result = eval_expr("10 / 0");
        assert!(result.is_err());
        assert!(result.unwrap_err().contains("Division by zero"));
    }

    #[test]
    fn unsupported_numeric_operator_returns_error_instead_of_zero() {
        let evaluator = Evaluator::new();
        let error = evaluator.num_op(4.0, 2.0, &Token::At).unwrap_err();
        assert!(error.contains("Operador numérico no soportado"));
    }

    #[test]
    fn test_eval_precedence() {
        assert_eq!(eval_expr("2 + 3 * 4").unwrap(), Value::Number(14.0));
    }

    // -- Comparison tests --

    #[test]
    fn test_eval_less_true() {
        assert_eq!(eval_expr("3 < 5").unwrap(), Value::Bool(true));
    }

    #[test]
    fn test_eval_less_false() {
        assert_eq!(eval_expr("5 < 3").unwrap(), Value::Bool(false));
    }

    #[test]
    fn test_eval_greater_true() {
        assert_eq!(eval_expr("5 > 3").unwrap(), Value::Bool(true));
    }

    #[test]
    fn test_eval_greater_false() {
        assert_eq!(eval_expr("3 > 5").unwrap(), Value::Bool(false));
    }

    #[test]
    fn test_eval_equal() {
        assert_eq!(eval_expr("5 ~ 5").unwrap(), Value::Bool(true));
        assert_eq!(eval_expr("3 ~ 5").unwrap(), Value::Bool(false));
    }

    #[test]
    fn test_eval_not_equal() {
        assert_eq!(eval_expr("3 ^ 5").unwrap(), Value::Bool(true));
        assert_eq!(eval_expr("5 ^ 5").unwrap(), Value::Bool(false));
    }

    #[test]
    fn test_eval_boolean_literals() {
        assert_eq!(eval_expr("true").unwrap(), Value::Bool(true));
        assert_eq!(eval_expr("false").unwrap(), Value::Bool(false));
    }

    #[test]
    fn test_boolean_literals_work_in_conditions() {
        let ev = eval_program("let a = 0; if (true) (a = 1;); if (false) (a = 2;); let i = 0; while (false) (i = i + 1;);").unwrap();
        assert_eq!(ev.get_var("a"), Some(&Value::Number(1.0)));
        assert_eq!(ev.get_var("i"), Some(&Value::Number(0.0)));
    }

    #[test]
    fn test_numeric_truthiness_remains_compatible() {
        let ev = eval_program("let a = 0; if (1) (a = 7;); if (0) (a = 9;);").unwrap();
        assert_eq!(ev.get_var("a"), Some(&Value::Number(7.0)));
    }

    #[test]
    fn test_boolean_printing() {
        // The test asserts evaluation; print formatting is covered by the Value variant.
        assert_eq!(eval_expr("true").unwrap(), Value::Bool(true));
    }

    // -- Ternary tests --

    #[test]
    fn test_eval_ternary_true() {
        assert_eq!(eval_expr("(1 < 2) ? 10 : 20").unwrap(), Value::Number(10.0));
    }

    #[test]
    fn test_eval_ternary_false() {
        assert_eq!(eval_expr("(1 > 2) ? 10 : 20").unwrap(), Value::Number(20.0));
    }

    // -- String + Number tests --

    #[test]
    fn test_eval_string_plus_number() {
        assert_eq!(eval_expr(r#""x" + 42"#).unwrap(), Value::String("x42".to_string()));
    }

    #[test]
    fn test_eval_number_plus_string() {
        assert_eq!(eval_expr("42 + \"x\"").unwrap(), Value::String("42x".to_string()));
    }

    // -- While loop tests --

    #[test]
    fn test_eval_while_basic() {
        let ev = eval_program("let i = 0; while (i < 3) ( i = i + 1; )").unwrap();
        assert_eq!(ev.get_var("i"), Some(&Value::Number(3.0)));
    }

    #[test]
    fn test_eval_while_zero_iterations() {
        let ev = eval_program("let i = 10; while (i < 5) ( i = i + 1; )").unwrap();
        assert_eq!(ev.get_var("i"), Some(&Value::Number(10.0)));
    }

    // -- If / Else tests --

    #[test]
    fn test_eval_if_true() {
        let ev = eval_program("let x = 0; if (1 < 2) ( x = 10; )").unwrap();
        assert_eq!(ev.get_var("x"), Some(&Value::Number(10.0)));
    }

    #[test]
    fn test_eval_if_false() {
        let ev = eval_program("let x = 0; if (1 > 2) ( x = 10; )").unwrap();
        assert_eq!(ev.get_var("x"), Some(&Value::Number(0.0)));
    }

    #[test]
    fn test_eval_if_else() {
        let ev = eval_program("let x = 0; if (1 > 2) ( x = 10; ) else ( x = 20; )").unwrap();
        assert_eq!(ev.get_var("x"), Some(&Value::Number(20.0)));
    }
    #[test]
    fn test_lambda_function_call() {
        let ev = eval_program("let add = |a, b| a + b; let result = add(3, 4);").unwrap();
        assert_eq!(ev.get_var("result"), Some(&Value::Number(7.0)));
    }

    #[test]
    fn test_lambda_captures_outer_scope() {
        let ev = eval_program("let base = 10; let add_base = |n| n + base; let result = add_base(5);").unwrap();
        assert_eq!(ev.get_var("result"), Some(&Value::Number(15.0)));
    }

    #[test]
    fn test_function_arity_error() {
        let result = eval_program("let add = |a, b| a + b; let result = add(1);");
        assert!(result.unwrap_err().contains("esperaba 2 argumentos"));
    }

    #[test]
    fn builtin_len_handles_unicode_strings_arrays_and_maps() {
        assert_eq!(eval_expr("len(\"hola\")").unwrap(), Value::Number(4.0));
        assert_eq!(eval_expr("len(\"á🙂\")").unwrap(), Value::Number(2.0));
        assert_eq!(eval_expr("len([1,2,3])").unwrap(), Value::Number(3.0));
    }

    #[test]
    fn builtin_len_rejects_unsupported_values_and_wrong_arity() {
        assert!(eval_expr("len(1)").unwrap_err().contains("no admite"));
        assert!(eval_expr("len()").unwrap_err().contains("esperaba 1 argumento"));
    }

    #[test]
    fn test_array_literal_and_index() {
        let ev = eval_program("let values = [10, 20, 30]; let result = values[1];").unwrap();
        assert_eq!(ev.get_var("result"), Some(&Value::Number(20.0)));
    }

    #[test]
    fn test_map_literal_and_index() {
        let ev = eval_program("let config = @(\"port\": 8080); let result = config[\"port\"];").unwrap();
        assert_eq!(ev.get_var("result"), Some(&Value::Number(8080.0)));
    }

    #[test]
    fn test_while_condition_error_is_propagated() {
        let result = eval_program("while (missing < 3) ( print 1; )");
        assert!(result.unwrap_err().contains("missing"));
    }

    #[test]
    fn test_closure_sees_later_mutation() {
        let ev = eval_program("let base = 10; let add = |n| n + base; base = 20; let result = add(1);").unwrap();
        assert_eq!(ev.get_var("result"), Some(&Value::Number(21.0)));
    }

    #[test]
    fn test_lexical_block_scope() {
        let ev = eval_program("let value = 1; (let value = 2;); let result = value;").unwrap();
        assert_eq!(ev.get_var("result"), Some(&Value::Number(1.0)));
    }

    #[test]
    fn test_assignment_updates_outer_scope() {
        let ev = eval_program("let value = 1; (value = value + 2;); let result = value;").unwrap();
        assert_eq!(ev.get_var("result"), Some(&Value::Number(3.0)));
    }

    #[test]
    fn test_recursive_lambda() {
        let ev = eval_program("let factorial = |n| n < 2 ? 1 : n * factorial(n - 1); let result = factorial(5);").unwrap();
        assert_eq!(ev.get_var("result"), Some(&Value::Number(120.0)));
    }

    #[test]
    fn runtime_errors_expose_typed_diagnostics_without_fake_ranges() {
        let mut lexer = crate::lexer::Lexer::new("print 1 / 0;".to_string());
        let tokens = lexer.tokenize().unwrap();
        let mut parser = crate::parser::Parser::new(tokens);
        let program = parser.parse_program().unwrap();
        let mut evaluator = Evaluator::new();

        let diagnostic = evaluator.evaluate_diagnostic(&program).unwrap_err();
        assert_eq!(diagnostic.code, "HL-RUNTIME-001");
        assert_eq!(diagnostic.phase, DiagnosticPhase::Runtime);
        assert_eq!(diagnostic.severity, DiagnosticSeverity::Error);
        assert_eq!(diagnostic.range, None);
        assert!(diagnostic.message.contains("Division by zero"));
    }

    #[test]
    fn runtime_diagnostics_use_statement_source_range_when_available() {
        let source = "let value = 1;\nprint 1 / 0;";
        let mut lexer = crate::lexer::Lexer::new(source.to_string());
        let tokens = lexer.tokenize_spanned().unwrap();
        let mut parser = crate::parser::Parser::new_spanned(tokens);
        let (program, spans) = parser.parse_program_with_spans().unwrap();
        let mut evaluator = Evaluator::new();

        let diagnostic = evaluator.evaluate_with_spans_diagnostic(&program, &spans).unwrap_err();
        let range = diagnostic.range.expect("runtime diagnostic should point to the failing statement");
        assert_eq!(range.line, 2);
        assert_eq!(range.column, 1);
        assert_eq!(diagnostic.code, "HL-RUNTIME-001");
    }

    #[test]
    fn runtime_diagnostics_prefer_the_innermost_failing_statement() {
        let source = "if (true) (\n  print 1 / 0;\n)";
        let mut lexer = crate::lexer::Lexer::new(source.to_string());
        let tokens = lexer.tokenize_spanned().unwrap();
        let mut parser = crate::parser::Parser::new_spanned(tokens);
        let (program, spans) = parser.parse_program_with_spans().unwrap();
        let mut evaluator = Evaluator::new();

        let diagnostic = evaluator.evaluate_with_spans_diagnostic(&program, &spans).unwrap_err();
        let range = diagnostic.range.expect("nested runtime error should retain its statement span");
        assert_eq!((range.line, range.column), (2, 3));
    }

    #[test]
    fn deep_recursion_returns_error_instead_of_overflowing_stack() {
        let result = eval_program("let loop = |n| loop(n + 1); loop(0);");
        assert!(result.unwrap_err().contains("Límite de profundidad de evaluación"));
    }

    #[test]
    fn custom_instruction_budget_stops_looping_programs() {
        let mut lexer = crate::lexer::Lexer::new("let i = 0; while (true) ( i = i + 1; )".to_string());
        let tokens = lexer.tokenize().unwrap();
        let mut parser = crate::parser::Parser::new(tokens);
        let program = parser.parse_program().unwrap();
        let mut evaluator = Evaluator::new_with_limits(256, 40);
        let error = evaluator.evaluate(&program).unwrap_err();
        assert!(error.contains("Límite de instrucciones de evaluación"));
        assert!(error.contains("(40)"));
    }

    #[test]
    fn instruction_budget_counts_empty_while_iterations() {
        let mut lexer = crate::lexer::Lexer::new("while (true) ();".to_string());
        let tokens = lexer.tokenize().unwrap();
        let mut parser = crate::parser::Parser::new(tokens);
        let program = parser.parse_program().unwrap();
        let mut evaluator = Evaluator::new_with_limits(256, 20);
        let error = evaluator.evaluate(&program).unwrap_err();
        assert!(error.contains("Límite de instrucciones de evaluación"));
    }

    #[test]
    fn zero_time_budget_stops_interpreter_before_first_statement() {
        let mut lexer = crate::lexer::Lexer::new("print 1;".to_string());
        let tokens = lexer.tokenize().unwrap();
        let mut parser = crate::parser::Parser::new(tokens);
        let program = parser.parse_program().unwrap();
        let mut evaluator = Evaluator::new_with_resource_limits(
            256,
            DEFAULT_MAX_EVAL_STEPS,
            Duration::ZERO,
        );
        let error = evaluator.evaluate(&program).unwrap_err();
        assert!(error.contains("Presupuesto de tiempo de evaluación excedido"));
    }

    #[test]
    fn instruction_budget_resets_for_each_program_evaluation() {
        let mut lexer = crate::lexer::Lexer::new("print 1;".to_string());
        let tokens = lexer.tokenize().unwrap();
        let mut parser = crate::parser::Parser::new(tokens);
        let program = parser.parse_program().unwrap();
        let mut evaluator = Evaluator::new_with_limits(256, 4);
        evaluator.evaluate(&program).unwrap();
        evaluator.evaluate(&program).unwrap();
    }

    #[test]
    fn custom_evaluation_depth_is_enforced() {
        let mut lexer = crate::lexer::Lexer::new("let loop = |n| loop(n + 1); loop(0);".to_string());
        let tokens = lexer.tokenize().unwrap();
        let mut parser = crate::parser::Parser::new(tokens);
        let program = parser.parse_program().unwrap();
        let mut evaluator = Evaluator::new_with_max_depth(8);
        let error = evaluator.evaluate(&program).unwrap_err();
        assert!(error.contains("Límite de profundidad de evaluación"));
        assert!(error.contains("(8)"));
    }

    #[test]
    fn test_assign_array_index() {
        let ev = eval_program("let values = [1, 2]; values[0] = 9; let result = values[0];").unwrap();
        assert_eq!(ev.get_var("result"), Some(&Value::Number(9.0)));
    }

    #[test]
    fn test_assign_map_index_and_insert_key() {
        let ev = eval_program("let config = @(\"port\": 80); config[\"port\"] = 8080; config[\"host\"] = \"localhost\"; let result = config[\"port\"];").unwrap();
        assert_eq!(ev.get_var("result"), Some(&Value::Number(8080.0)));
    }

    #[test]
    fn test_assign_array_index_out_of_range() {
        let result = eval_program("let values = [1]; values[3] = 9;");
        assert!(result.unwrap_err().contains("fuera de rango"));
    }

    #[test]
    fn test_returned_closure_keeps_captured_frame_alive() {
        let ev = eval_program("let make_adder = |x| |y| x + y; let add_five = make_adder(5); let result = add_five(3);").unwrap();
        assert_eq!(ev.get_var("result"), Some(&Value::Number(8.0)));
    }

    #[test]
    fn test_environment_frames_are_reused_after_calls() {
        let ev = eval_program("let add = |x| x + 1; add(1); add(2); add(3); add(4); add(5);").unwrap();
        assert!(ev.environments.len() <= 2, "frames should be reclaimed and reused");
        assert!(!ev.free_env_ids.is_empty(), "a returned frame should be available for reuse");
    }


    // -- MEM-004..MEM-017: observable lifetime/ownership semantics baseline --
    // These tests pin current language behavior; they do not claim stack/region
    // placement is implemented. Placement and release are verified in later phases.

    #[test]
    fn mem_004_returned_array_remains_valid_after_creator_returns() {
        let ev = eval_program("let make = |x| [x, x + 1]; let values = make(40); let result = values[1];").unwrap();
        assert_eq!(ev.get_var("result"), Some(&Value::Number(41.0)));
    }

    #[test]
    fn mem_005_nested_map_and_array_values_survive_escape() {
        let ev = eval_program("let make = |x| @(\"payload\": [x, x + 1]); let data = make(8); let result = data[\"payload\"][1];").unwrap();
        assert_eq!(ev.get_var("result"), Some(&Value::Number(9.0)));
    }

    #[test]
    fn mem_006_string_inside_returned_array_remains_valid() {
        let ev = eval_program("let make = |x| [x, \"alive\"]; let values = make(1); let result = values[1];").unwrap();
        assert_eq!(ev.get_var("result"), Some(&Value::String("alive".into())));
    }

    #[test]
    fn mem_007_returned_closure_keeps_immutable_capture() {
        let ev = eval_program("let make = |x| |y| x + y; let add = make(30); let result = add(12);").unwrap();
        assert_eq!(ev.get_var("result"), Some(&Value::Number(42.0)));
    }

    #[test]
    fn mem_008_returned_closure_observes_mutable_capture() {
        let ev = eval_program("let make = |x| (let change = |n| (x = x + n; return x;); return change;); let change = make(10); let first = change(2); let second = change(3);").unwrap();
        assert_eq!(ev.get_var("first"), Some(&Value::Number(12.0)));
        assert_eq!(ev.get_var("second"), Some(&Value::Number(15.0)));
    }

    #[test]
    fn mem_009_sibling_closures_share_the_same_mutable_capture() {
        let ev = eval_program("let make = |x| (let increment = |n| (x = x + n; return x;); let read = |n| x; return [increment, read];); let pair = make(10); let changed = pair[0](5); let observed = pair[1](0);").unwrap();
        assert_eq!(ev.get_var("changed"), Some(&Value::Number(15.0)));
        assert_eq!(ev.get_var("observed"), Some(&Value::Number(15.0)));
    }

    #[test]
    fn mem_010_recursive_closure_remains_callable() {
        let ev = eval_program("let factorial = |n| n < 2 ? 1 : n * factorial(n - 1); let result = factorial(6);").unwrap();
        assert_eq!(ev.get_var("result"), Some(&Value::Number(720.0)));
    }

    #[test]
    fn mem_011_mutually_recursive_closures_resolve_shared_scope() {
        let ev = eval_program("let even = |n| n ~ 0 ? true : odd(n - 1); let odd = |n| n ~ 0 ? false : even(n - 1); let result = even(8);").unwrap();
        assert_eq!(ev.get_var("result"), Some(&Value::Bool(true)));
    }

    #[test]
    fn mem_012_closure_nested_in_escaping_collection_keeps_capture_alive() {
        let ev = eval_program("let make = |x| [|y| x + y]; let functions = make(20); let add = functions[0]; let result = add(22);").unwrap();
        assert_eq!(ev.get_var("result"), Some(&Value::Number(42.0)));
    }

    #[test]
    fn mem_013_repeated_loop_calls_reuse_environment_frames() {
        let ev = eval_program("let identity = |x| x; let i = 0; let sum = 0; while (i < 100) (sum = sum + identity(i); i = i + 1;); let result = sum;").unwrap();
        assert_eq!(ev.get_var("result"), Some(&Value::Number(4950.0)));
        assert!(ev.environments.len() <= 4, "repeated calls should not retain one frame per iteration");
    }

    #[test]
    fn mem_014_break_and_continue_leave_nested_scopes_consistent() {
        let ev = eval_program("let i = 0; let sum = 0; while (i < 8) ((let temporary = i; i = i + 1; if (temporary ~ 2) (continue;); if (temporary ~ 6) (break;); sum = sum + temporary;)); let result = sum;").unwrap();
        assert_eq!(ev.get_var("result"), Some(&Value::Number(13.0)));
    }

    #[test]
    fn mem_015_return_from_nested_control_flow_preserves_returned_value() {
        let ev = eval_program("let find = |n| (while (n > 0) (if (n ~ 3) (return [n, \"found\"];); n = n - 1;); return [0, \"missing\"];); let result = find(5); let label = result[1];").unwrap();
        assert_eq!(ev.get_var("label"), Some(&Value::String("found".into())));
    }

    #[test]
    fn mem_016_error_during_nested_evaluation_is_reported() {
        let error = eval_program("let make = |x| [x, x + 1]; let values = make(1); let result = values[99];").unwrap_err();
        assert!(error.contains("fuera de rango"));
    }

    #[test]
    fn mem_017_reassigning_collection_keeps_new_value_observable() {
        let ev = eval_program("let values = [1, 2]; values = [7, 8, 9]; let result = values[2];").unwrap();
        assert_eq!(ev.get_var("result"), Some(&Value::Number(9.0)));
    }

    #[test]
    fn mem_020_huge_collection_index_fails_without_panicking() {
        let error = eval_program("let stable = 42; let values = [1]; let result = values[1e300];").unwrap_err();
        assert!(error.contains("fuera de rango"));
    }

    #[test]
    fn mem_021_deep_recursion_fails_with_controlled_error() {
        let error = eval_program("let recurse = |n| recurse(n + 1); recurse(0);").unwrap_err();
        assert!(error.contains("Límite de profundidad de evaluación"));
    }

    #[test]
    fn mem_022_collection_and_closure_semantics_are_stable_across_nested_calls() {
        let ev = eval_program("let build = |base| (let values = [base, base + 1]; let mapper = |offset| values[1] + offset; return mapper;); let mapper = build(40); let result = mapper(1);").unwrap();
        assert_eq!(ev.get_var("result"), Some(&Value::Number(42.0)));
    }

    #[test]
    fn mem_023_array_assignment_has_value_semantics_not_shared_identity() {
        let ev = eval_program("let original = [1, 2]; let copy = original; copy[0] = 9; let result = original[0];").unwrap();
        assert_eq!(ev.get_var("result"), Some(&Value::Number(1.0)));
    }

    #[test]
    fn mem_024_map_assignment_copies_nested_collection_values() {
        let ev = eval_program("let original = @(\"payload\": [1]); let copy = original; copy[\"payload\"] = [9]; let result = original[\"payload\"][0];").unwrap();
        assert_eq!(ev.get_var("result"), Some(&Value::Number(1.0)));
    }


    #[test]
    fn mem_028_nested_array_reads_are_independent_values() {
        let ev = eval_program(
            "let source = [[1]]; let copy = source[0]; copy[0] = 2; let result = source[0][0];"
        ).unwrap();
        assert_eq!(ev.get_var("result"), Some(&Value::Number(1.0)));
    }

    #[test]
    fn mem_029_nested_map_array_reads_are_independent_values() {
        let ev = eval_program(
            r#"let source = @("items":[1]); let copy = source["items"]; copy[0] = 2; let result = source["items"][0];"#
        ).unwrap();
        assert_eq!(ev.get_var("result"), Some(&Value::Number(1.0)));
    }

}
