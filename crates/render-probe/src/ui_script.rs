//! Bounded APT/AVM1 game-script executor. This does not execute PowerPC code.
//! Unknown operations and host services stop execution without a dummy result.
use crate::{Result, sha256, ui_actions::inspect_actions, ui_assets::UiScene};
use serde_json::{Value as Json, json};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Debug, PartialEq)]
enum Value {
    Undefined,
    Null,
    Bool(bool),
    Number(f64),
    String(String),
    Object(usize),
    Native(&'static str),
    External(String),
}
impl Value {
    fn truth(&self) -> Result<bool> {
        Ok(match self {
            Self::Undefined | Self::Null => false,
            Self::Bool(v) => *v,
            Self::Number(v) => *v != 0. && !v.is_nan(),
            Self::String(v) => !v.is_empty(),
            Self::External(_) => return Err("truth test of unresolved external binding".into()),
            _ => true,
        })
    }
    fn name(&self) -> Result<String> {
        match self {
            Self::String(v) => Ok(v.clone()),
            Self::Number(v)
                if v.is_finite() && v.fract() == 0. && v.abs() <= 9_007_199_254_740_991. =>
            {
                Ok(v.to_string())
            }
            _ => Err("property/function name is not a supported string/number".into()),
        }
    }
    fn object(&self) -> Result<usize> {
        if let Self::Object(v) = self {
            Ok(*v)
        } else {
            Err("member target is not an object".into())
        }
    }
}
struct Object {
    name: String,
    fields: BTreeMap<String, Value>,
    flags: BTreeMap<String, u32>,
    prototype: Option<usize>,
    function: Option<Json>,
    movie: bool,
    strict_missing: bool,
    function_target: Option<usize>,
    super_constructor: Option<usize>,
    external_callable: Option<String>,
    native_callable: Option<&'static str>,
    constructing: bool,
    apt_prototype: bool,
    array: Option<Vec<Value>>,
}
#[derive(Clone, Copy, PartialEq, Eq)]
enum CallKind {
    Method,
    Constructor,
}
struct Frame {
    this: Value,
    target: usize,
    locals: BTreeMap<String, Value>,
    registers: Vec<Value>,
    stack: Vec<Value>,
}
impl Frame {
    fn pop(&mut self) -> Result<Value> {
        self.stack.pop().ok_or("APT operand stack underflow".into())
    }
    fn arguments(&mut self) -> Result<Vec<Value>> {
        let Value::Number(n) = self.pop()? else {
            return Err("non-numeric APT argument count".into());
        };
        if !(0. ..=256.).contains(&n) || n.fract() != 0. {
            return Err("APT argument count outside budget".into());
        }
        (0..n as usize).map(|_| self.pop()).collect()
    }
}
struct Machine {
    objects: Vec<Object>,
    trace: Vec<Json>,
    events: Vec<Json>,
    steps: usize,
    completed: usize,
    offset: usize,
    global: usize,
    root: usize,
    high_def: bool,
    call_stack: Vec<usize>,
}
impl Machine {
    fn alloc(&mut self, name: String, movie: bool) -> Result<usize> {
        if self.objects.len() >= 4096 {
            return Err("APT object budget exceeded".into());
        }
        let id = self.objects.len();
        self.objects.push(Object {
            name,
            fields: BTreeMap::new(),
            flags: BTreeMap::new(),
            prototype: None,
            function: None,
            movie,
            strict_missing: false,
            function_target: None,
            super_constructor: None,
            external_callable: None,
            native_callable: None,
            constructing: false,
            apt_prototype: false,
            array: None,
        });
        Ok(id)
    }
    fn describe(&self, v: &Value) -> Json {
        match v {
            Value::Undefined => json!({"type":"undefined"}),
            Value::Null => Json::Null,
            Value::Bool(v) => json!(v),
            Value::Number(v) => json!(v),
            Value::String(v) => json!(v),
            Value::Object(id) => json!({"object":id,"name":self.objects[*id].name}),
            Value::Native(n) => json!({"native":n}),
            Value::External(n) => json!({"unresolved_external":n}),
        }
    }
    fn get(&self, object: &Value, name: &str) -> Result<Value> {
        Ok(self.lookup(object, name)?.unwrap_or(Value::Undefined))
    }
    fn lookup(&self, object: &Value, name: &str) -> Result<Option<Value>> {
        if let Value::External(path) = object {
            return Ok(Some(Value::External(format!("{path}.{name}"))));
        }
        let mut id = object.object()?;
        for _ in 0..64 {
            if let Some(elements) = &self.objects[id].array {
                return if name == "length" {
                    // AptArray getter 827FE290, wordlist id 1: load +40.
                    Ok(Some(Value::Number(elements.len() as f64)))
                } else if array_data_name(name) && self.objects[id].fields.contains_key(name) {
                    // Non-index strings fall through to the array's hash at
                    // 827FEC84. Missing/inherited property semantics stay strict.
                    Ok(self.objects[id].fields.get(name).cloned())
                } else {
                    Err(format!("unimplemented Array property {name}"))
                };
            }
            if let Some(value) = self.objects[id].fields.get(name) {
                return Ok(Some(value.clone()));
            }
            if self.objects[id].strict_missing {
                return Err(format!(
                    "unresolved host property {}.{name}",
                    self.objects[id].name
                ));
            }
            if let Some(next) = self.objects[id].prototype {
                id = next;
            } else {
                return Ok(None);
            }
        }
        Err("APT prototype depth exceeded".into())
    }
    fn set(&mut self, object: &Value, name: String, value: Value) -> Result<()> {
        let id = object.object()?;
        if self.objects[id].array.is_some() && !array_data_name(&name) {
            return Err(format!("unimplemented Array property write {name}"));
        }
        if self.objects[id].fields.len() >= 4096 && !self.objects[id].fields.contains_key(&name) {
            return Err("APT property budget exceeded".into());
        }
        if self.objects[id].flags.get(&name).copied().unwrap_or(0) & 4 != 0 {
            return Err("write to readonly APT property".into());
        }
        self.events.push(json!({"offset":self.offset,"event":"set-member","object":self.describe(object),"property":name,"value":self.describe(&value)}));
        self.objects[id].fields.insert(name, value);
        Ok(())
    }
    fn variable(&self, frame: &Frame, name: &str) -> Result<Value> {
        if name == "_global" {
            return Ok(Value::Object(self.global));
        }
        if let Some(v) = frame.locals.get(name) {
            return Ok(v.clone());
        }
        if let Some(value) = self.lookup(&Value::Object(frame.target), name)? {
            Ok(value)
        } else {
            self.get(&Value::Object(self.global), name)
        }
    }
    fn native(&mut self, name: &str, this: Value, args: Vec<Value>) -> Result<Value> {
        self.events.push(json!({"offset":self.offset,"event":"native-call","name":name,"this":self.describe(&this),"arguments":args.iter().map(|v|self.describe(v)).collect::<Vec<_>>() }));
        match name {
            "Array.constructor"
                if args.is_empty() && self.objects[this.object()?].array.is_some() =>
            {
                // Same pure type-3 singleton callback 824FDF00 as MovieClip.
                // 82812E40 already allocated the type-14 instance separately.
                Ok(Value::Undefined)
            }
            "MovieClip.constructor" if args.is_empty() => {
                let prototype = this.object()?;
                if !self.objects[prototype].apt_prototype {
                    return Err("MovieClip parent receiver is not a recovered AptPrototype".into());
                }
                let constructor = self.objects[prototype]
                    .super_constructor
                    .ok_or("MovieClip parent call requires its recovered prototype receiver")?;
                if self.objects[constructor].native_callable != Some("MovieClip.constructor") {
                    return Err("MovieClip parent receiver has a different superclass".into());
                }
                // Original callback 0x824FDF00 only loads [0x82D9BD48], the
                // same type-3 singleton used by PushUndefined (0x8281C088).
                // Instance allocation belongs to NewObject, not this callback.
                Ok(Value::Undefined)
            }
            "MovieClip.stop" if args.is_empty() && self.objects[this.object()?].movie => {
                self.set(&this, "__playing".into(), Value::Bool(false))?;
                Ok(Value::Undefined)
            }
            "Game.IsHighDef" if args.is_empty() => Ok(Value::Bool(self.high_def)),
            "ASSetPropFlags" if args.len() == 3 => {
                let id = args[0].object()?;
                if self.objects[id].array.is_some() {
                    return Err("Array property flags are unresolved".into());
                }
                let Value::Number(set) = args[2] else {
                    return Err("unsupported ASSetPropFlags flags".into());
                };
                if args[1] != Value::Null || set != 1. {
                    return Err("only original all-property dont-enumerate ASSetPropFlags contract is supported".into());
                }
                for key in self.objects[id].fields.clone().keys() {
                    let flags = self.objects[id].flags.entry(key.clone()).or_default();
                    *flags |= 1;
                }
                Ok(Value::Undefined)
            }
            _ => Err(format!(
                "unsupported host method {name}; no result supplied"
            )),
        }
    }
    fn invoke(
        &mut self,
        function: Value,
        this: Value,
        args: Vec<Value>,
        target: usize,
        depth: usize,
        kind: CallKind,
    ) -> Result<Value> {
        if depth > 16 {
            return Err("APT call depth exceeded".into());
        }
        match function {
            Value::Native(name) => self.native(name, this, args),
            Value::External(name) => {
                self.events.push(json!({"offset":self.offset,"event":"unresolved-call","name":name,"this":self.describe(&this),"arguments":args.iter().map(|v|self.describe(v)).collect::<Vec<_>>(),"continued":false}));
                Err(format!(
                    "unresolved external call {name}; constructor stopped without a return value"
                ))
            }
            Value::Object(id) => {
                if let Some(name) = self.objects[id].native_callable {
                    return self.native(name, this, args);
                }
                if let Some(name) = self.objects[id].external_callable.clone() {
                    return self.invoke(Value::External(name), this, args, target, depth, kind);
                }
                if self.objects[id].function_target != Some(target) {
                    return Err("cross-movie function scope is unresolved".into());
                }
                let function = self.objects[id]
                    .function
                    .clone()
                    .ok_or("attempted to call non-function object")?;
                let count = number(&function, "register_count")?;
                if count > 256 {
                    return Err("function register count exceeds budget".into());
                }
                let flags = number(&function, "flags")?;
                if flags & !0x13b != 0 || flags & 0x8 == 0 || !matches!(flags & 0x30, 0x10 | 0x20) {
                    return Err("unsupported function preload/scope flags".into());
                }
                if flags & 3 == 3 {
                    return Err("contradictory this preload/suppress flags".into());
                }
                let mut frame = Frame {
                    this: this.clone(),
                    target,
                    locals: BTreeMap::new(),
                    registers: vec![Value::Undefined; count + 1],
                    stack: Vec::new(),
                };
                let mut register = 1;
                if flags & 1 != 0 {
                    *frame
                        .registers
                        .get_mut(register)
                        .ok_or("this preload register outside function")? = this.clone();
                    register += 1;
                }
                if flags & 2 == 0 {
                    frame.locals.insert("this".into(), this);
                }
                if flags & 0x10 != 0 {
                    let superclass = self.objects[id]
                        .super_constructor
                        .ok_or("preloaded super has no recovered inheritance")?;
                    let prototype = self.get(&Value::Object(id), "prototype")?.object()?;
                    let instance = frame.this.object()?;
                    if kind != CallKind::Constructor
                        || !self.objects[instance].constructing
                        || self.objects[instance].prototype != Some(prototype)
                        || self.objects[prototype].super_constructor != Some(superclass)
                        || !self.objects[prototype].apt_prototype
                    {
                        return Err(
                            "super preload outside verified NewObject constructor scope".into()
                        );
                    }
                    // Original super lookup returns the child AptPrototype;
                    // CallMethod resolves its +28 superclass constructor.
                    *frame
                        .registers
                        .get_mut(register)
                        .ok_or("super preload register outside function")? =
                        Value::Object(prototype);
                    register += 1;
                }
                if flags & 0x100 != 0 {
                    *frame
                        .registers
                        .get_mut(register)
                        .ok_or("global preload register outside function")? =
                        Value::Object(self.global);
                }
                let parameters = function["parameters"]
                    .as_array()
                    .ok_or("missing parameters")?;
                for (i, param) in parameters.iter().enumerate() {
                    let value = args.get(i).cloned().unwrap_or(Value::Undefined);
                    let reg = number(param, "register")?;
                    if reg == 0 {
                        frame.locals.insert(string(param, "name")?.into(), value);
                    } else {
                        *frame
                            .registers
                            .get_mut(reg)
                            .ok_or("parameter register outside function")? = value;
                    }
                }
                self.call_stack.push(number(&function, "offset")?);
                let result = self.execute(&function["body"], &mut frame, depth + 1);
                if result.is_ok() {
                    self.call_stack.pop();
                }
                result
            }
            _ => Err("unresolved/non-callable APT method; no dummy return supplied".into()),
        }
    }
    fn execute(&mut self, body: &Json, frame: &mut Frame, depth: usize) -> Result<Value> {
        let mut pool = body["initial_dictionary_indices"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        let instructions = body["instructions"]
            .as_array()
            .ok_or("missing instructions")?;
        let mut index = 0;
        let offsets: BTreeMap<_, _> = instructions
            .iter()
            .enumerate()
            .map(|(i, v)| Ok((number(v, "offset")?, i)))
            .collect::<Result<_>>()?;
        while index < instructions.len() {
            self.steps += 1;
            if self.steps > 65536 || frame.stack.len() > 4096 {
                return Err("APT instruction/stack budget exceeded".into());
            }
            let ins = &instructions[index];
            index += 1;
            self.offset = number(ins, "offset")?;
            let op = string(ins, "operation")?;
            self.trace.push(json!({"offset":self.offset,"operation":op,"depth":depth,"stack_depth":frame.stack.len()}));
            if ins.get("dictionary_index").is_some()
                && pool.get(number(ins, "dictionary_index")?) != Some(&ins["constant_index"])
            {
                return Err(
                    "executed dictionary differs from decoded reference; no substituted constant"
                        .into(),
                );
            }
            match op {
                "End" => {
                    self.completed += 1;
                    return Ok(Value::Undefined);
                }
                "Return" => {
                    let value = frame.pop()?;
                    self.completed += 1;
                    return Ok(value);
                }
                "DefineDictionary" => {
                    pool = ins["constant_indices"]
                        .as_array()
                        .ok_or("missing dictionary entries")?
                        .clone();
                }
                "PushThisVariable" | "PushThis" => frame.stack.push(frame.this.clone()),
                "PushGlobalVariable" | "PushGlobal" => frame.stack.push(Value::Object(self.global)),
                "PushZero" => frame.stack.push(Value::Number(0.)),
                "PushOne" => frame.stack.push(Value::Number(1.)),
                "PushTrue" => frame.stack.push(Value::Bool(true)),
                "PushFalse" => frame.stack.push(Value::Bool(false)),
                "PushNull" => frame.stack.push(Value::Null),
                "PushUndefined" => frame.stack.push(Value::Undefined),
                "PushByte" | "PushWord" => frame
                    .stack
                    .push(Value::Number(number(ins, "value")? as f64)),
                "PushDword" => frame.stack.push(Value::Number(
                    number(ins, "big_endian_bits")? as u32 as i32 as f64,
                )),
                "PushFloatBits" => {
                    let value = f32::from_bits(number(ins, "big_endian_bits")? as u32);
                    if !value.is_finite() {
                        return Err("nonfinite APT float is unsupported".into());
                    }
                    frame.stack.push(Value::Number(value as f64));
                }
                "PushString" => frame
                    .stack
                    .push(Value::String(string(ins, "string")?.into())),
                "DictionaryPush" => frame.stack.push(constant(&ins["value"])?),
                "PushRegister" => frame.stack.push(
                    frame
                        .registers
                        .get(number(ins, "value")?)
                        .ok_or("read register outside function")?
                        .clone(),
                ),
                "StoreRegister" => {
                    let value = frame
                        .stack
                        .last()
                        .ok_or("store-register stack underflow")?
                        .clone();
                    *frame
                        .registers
                        .get_mut(number(ins, "value")?)
                        .ok_or("write register outside function")? = value;
                }
                "Pop" => {
                    // Original dispatch 82813E90 records the entry stack depth
                    // at +100; opcode 17's handler 828157D0 only pops above it.
                    // The isolated initializer starts at absolute depth zero.
                    // Nested entry depths (and depth-one deferred releases)
                    // need original caller state before tolerating an empty Pop.
                    if frame.stack.is_empty() && depth != 0 {
                        return Err(
                            "empty Pop in nested frame requires original absolute stack depth"
                                .into(),
                        );
                    }
                    let removed = frame.stack.pop().is_some();
                    self.events.push(json!({"offset":self.offset,"event":"discard-stack-value","removed":removed,"local_stack_floor":0,"original_handler":"0x828157D0"}));
                }
                "Not" => {
                    let value = frame.pop()?;
                    frame.stack.push(Value::Bool(!value.truth()?));
                }
                "Equals2" => {
                    let rhs = frame.pop()?;
                    let lhs = frame.pop()?;
                    let result = equals(&lhs, &rhs)?;
                    frame.stack.push(Value::Bool(result));
                }
                "GetVariable" | "DictionaryGetVariable" | "StringGetVariable" => {
                    let name = operand_name(ins, frame)?;
                    let value = self.variable(frame, &name)?;
                    frame.stack.push(value);
                }
                "GetMember" | "DictionaryGetMember" | "StringGetMember" => {
                    let name = operand_name(ins, frame)?;
                    let object = frame.pop()?;
                    frame.stack.push(self.get(&object, &name)?);
                }
                "SetMember" => {
                    let value = frame.pop()?;
                    let name = frame.pop()?.name()?;
                    let object = frame.pop()?;
                    self.set(&object, name, value)?;
                }
                "DefineLocal" => {
                    let value = frame.pop()?;
                    let name = frame.pop()?.name()?;
                    frame.locals.insert(name, value);
                }
                "DefineFunction2" | "DefineFunction" => {
                    let captured = ins["body"]["initial_dictionary_indices"]
                        .as_array()
                        .cloned()
                        .unwrap_or_default();
                    if pool != captured {
                        return Err("function dictionary capture differs from executed pool".into());
                    }
                    if depth != 0 || !frame.locals.is_empty() {
                        verify_closed_wrapper(ins)?;
                        self.events.push(json!({"offset":self.offset,"event":"verified-closed-wrapper","capture":"global-and-parameter-registers-only","body_executed":false}));
                    }
                    let id = self.alloc(format!("function@{:#x}", self.offset), false)?;
                    let prototype = self.alloc(format!("prototype@{:#x}", self.offset), false)?;
                    self.objects[id]
                        .fields
                        .insert("prototype".into(), Value::Object(prototype));
                    self.objects[id].function = Some(ins.clone());
                    self.objects[id].function_target = Some(frame.target);
                    let name = string(ins, "name")?;
                    if name.is_empty() {
                        frame.stack.push(Value::Object(id));
                    } else {
                        frame.locals.insert(name.into(), Value::Object(id));
                    }
                }
                "CallMethod" | "CallMethodPop" | "DictionaryCallMethodPop" => {
                    let name = if op == "DictionaryCallMethodPop" {
                        constant(&ins["value"])?
                    } else {
                        frame.pop()?
                    };
                    let this = frame.pop()?;
                    let args = frame.arguments()?;
                    let direct = matches!(&name, Value::Undefined)
                        || matches!(&name,Value::String(v) if v.is_empty());
                    let (function, receiver) = if direct {
                        if let Value::Object(id) = &this
                            && self.objects[*id].apt_prototype
                            && let Some(parent) = self.objects[*id].super_constructor
                        {
                            // Original undefined-name/type-20 CallMethod uses
                            // the prototype operand as the native receiver.
                            if self.objects[parent].native_callable != Some("MovieClip.constructor")
                                && self.objects[parent].external_callable.is_none()
                            {
                                return Err(
                                    "script superclass receiver binding is unresolved".into()
                                );
                            }
                            (Value::Object(parent), this)
                        } else {
                            (this, frame.this.clone())
                        }
                    } else {
                        (self.get(&this, &name.name()?)?, this)
                    };
                    let result = self.invoke(
                        function,
                        receiver,
                        args,
                        frame.target,
                        depth,
                        CallKind::Method,
                    )?;
                    if op == "CallMethod" {
                        frame.stack.push(result);
                    }
                }
                "CallFunction" | "CallFunctionPop" | "DictionaryCallFunctionPop" => {
                    let name = operand_name(ins, frame)?;
                    let args = frame.arguments()?;
                    let function = self.variable(frame, &name)?;
                    if matches!(function, Value::Object(_)) {
                        return Err("script CallFunction receiver binding is unresolved".into());
                    }
                    let result = self.invoke(
                        function,
                        Value::Object(self.global),
                        args,
                        frame.target,
                        depth,
                        CallKind::Method,
                    )?;
                    if op == "CallFunction" {
                        frame.stack.push(result);
                    }
                }
                "NewObject" => {
                    let name = frame.pop()?.name()?;
                    let args = frame.arguments()?;
                    let function = self.variable(frame, &name)?;
                    if !matches!(function, Value::Object(_)) {
                        return Err(format!(
                            "unresolved NewObject class {name}; original instance allocation is not implemented"
                        ));
                    }
                    let class = function.object()?;
                    let array = name == "Array";
                    if array
                        && (self.objects[class].native_callable != Some("Array.constructor")
                            || !args.is_empty())
                    {
                        return Err(
                            "only the recovered zero-argument Array binding is supported".into(),
                        );
                    }
                    if !array && self.objects[class].native_callable == Some("Array.constructor") {
                        return Err("aliased Array construction is unresolved".into());
                    }
                    let prototype = self.get(&function, "prototype")?.object()?;
                    let id = self.alloc(format!("instance:{name}"), false)?;
                    self.objects[id].prototype = Some(prototype);
                    if array {
                        self.objects[id].array = Some(Vec::new());
                        self.events.push(json!({"offset":self.offset,"event":"allocate-array","object":id,"apt_type":14,"length":0,"original_capacity":0,"original_buffer_null":true,"original_constructor":"0x827FDC00"}));
                    }
                    self.objects[id].constructing = true;
                    self.invoke(
                        function,
                        Value::Object(id),
                        args,
                        frame.target,
                        depth,
                        CallKind::Constructor,
                    )?;
                    self.objects[id].constructing = false;
                    frame.stack.push(Value::Object(id));
                }
                "InitArray" => {
                    // 82817148 reads the count, then takes topmost value first
                    // into element zero. It directly allocates type14; unlike
                    // NewObject it neither attaches a class nor calls it.
                    let elements = frame.arguments()?;
                    let id = self.alloc(format!("array-literal@{:#x}", self.offset), false)?;
                    self.events.push(json!({"offset":self.offset,"event":"initialize-array","object":id,"apt_type":14,"length":elements.len(),"original_handler":"0x82817148"}));
                    self.objects[id].array = Some(elements);
                    frame.stack.push(Value::Object(id));
                }
                "Extends" => {
                    let superclass = frame.pop()?.object()?;
                    let subclass = frame.pop()?.object()?;
                    let inherited = self
                        .get(&Value::Object(superclass), "prototype")?
                        .object()?;
                    if self.objects[subclass].function.is_none() {
                        return Err("Extends subclass is not a recovered function".into());
                    }
                    let prototype =
                        self.alloc(format!("inherited-prototype@{:#x}", self.offset), false)?;
                    self.objects[prototype].prototype = Some(inherited);
                    self.objects[prototype].apt_prototype = true;
                    self.objects[prototype].super_constructor = Some(superclass);
                    self.objects[prototype]
                        .fields
                        .insert("__constructor__".into(), Value::Object(superclass));
                    self.objects[subclass]
                        .fields
                        .insert("prototype".into(), Value::Object(prototype));
                    self.objects[subclass].super_constructor = Some(superclass);
                }
                "Branch" | "BranchIfTrue" | "BranchIfFalse" => {
                    let branch = if op == "Branch" {
                        true
                    } else {
                        frame.pop()?.truth()? == (op == "BranchIfTrue")
                    };
                    if branch {
                        let target = number(ins, "target_offset")?;
                        index = if target == number(body, "end_offset")? {
                            instructions.len()
                        } else {
                            *offsets.get(&target).ok_or("branch outside current body")?
                        };
                    }
                }
                "Stop" => {
                    self.native("MovieClip.stop", Value::Object(frame.target), vec![])?;
                }
                "Delete" => {
                    let name = frame.pop()?.name()?;
                    let target = frame.pop()?.object()?;
                    if self.objects[target].array.is_some() {
                        return Err("Array property deletion is unresolved".into());
                    }
                    if self.objects[target].flags.get(&name).copied().unwrap_or(0) & 2 != 0 {
                        frame.stack.push(Value::Bool(false));
                    } else {
                        self.objects[target].fields.remove(&name);
                        frame.stack.push(Value::Bool(true));
                    }
                }
                _ => return Err(format!("unsupported APT operation {op}; no continuation")),
            }
            self.completed += 1;
        }
        Ok(Value::Undefined)
    }
}
fn array_data_name(name: &str) -> bool {
    // The reached template names take the ordinary hash fallback. Numeric,
    // built-in, special prototype and coercion-sensitive names stay unsupported.
    name.bytes().next().is_some_and(|b| b.is_ascii_alphabetic())
        && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
        && !matches!(
            name,
            "length"
                | "pop"
                | "sort"
                | "shift"
                | "sortOn"
                | "unshift"
                | "toString"
                | "join"
                | "concat"
                | "push"
                | "slice"
                | "splice"
                | "reverse"
                | "prototype"
                | "constructor"
        )
}
/// Prove that a nested function cannot observe an omitted lexical environment.
/// The recovered wrappers are straight-line, anonymous functions using only the
/// preloaded global and explicit parameter registers. Named method calls require
/// an explicit receiver; the undefined-name form can read implicit `this`.
fn verify_closed_wrapper(function: &Json) -> Result<()> {
    if string(function, "operation")? != "DefineFunction2"
        || !string(function, "name")?.is_empty()
        || number(function, "flags")? != 0x12a
    {
        return Err("nested function has unresolved lexical/preload scope".into());
    }
    let count = number(function, "register_count")?;
    if !(1..=256).contains(&count) {
        return Err("closed wrapper register count outside budget".into());
    }
    let mut registers = BTreeSet::from([1]);
    for parameter in function["parameters"]
        .as_array()
        .ok_or("missing parameters")?
    {
        let register = number(parameter, "register")?;
        if register < 2 || register > count || !registers.insert(register) {
            return Err("closed wrapper parameter aliases a preload or another parameter".into());
        }
    }
    let mut stack: Vec<Option<Value>> = vec![];
    let pop = |stack: &mut Vec<Option<Value>>| {
        stack
            .pop()
            .ok_or_else(|| "closed wrapper stack underflow".to_string())
    };
    let instructions = function["body"]["instructions"]
        .as_array()
        .ok_or("missing instructions")?;
    for (index, ins) in instructions.iter().enumerate() {
        let op = string(ins, "operation")?;
        match op {
            "PushRegister" => {
                if !registers.contains(&number(ins, "value")?) {
                    return Err("closed wrapper reads an unproven register".into());
                }
                stack.push(None);
            }
            "PushZero" => stack.push(Some(Value::Number(0.))),
            "PushOne" => stack.push(Some(Value::Number(1.))),
            "PushByte" | "PushWord" => {
                stack.push(Some(Value::Number(number(ins, "value")? as f64)))
            }
            "DictionaryPush" => stack.push(Some(constant(&ins["value"])?)),
            "Equals2" => {
                pop(&mut stack)?;
                pop(&mut stack)?;
                stack.push(None);
            }
            "DictionaryGetMember" => {
                constant(&ins["value"])?.name()?;
                pop(&mut stack)?;
                stack.push(None);
            }
            "CallMethod" | "DictionaryCallMethodPop" => {
                let name = if op == "CallMethod" {
                    pop(&mut stack)?.ok_or("closed wrapper method name is not statically known")?
                } else {
                    constant(&ins["value"])?
                };
                if !matches!(name, Value::String(ref value) if !value.is_empty()) {
                    return Err("closed wrapper call could read implicit this".into());
                }
                pop(&mut stack)?; // Explicit receiver, independent of captured locals.
                let Some(Value::Number(arguments)) = pop(&mut stack)? else {
                    return Err("closed wrapper argument count is not statically known".into());
                };
                if !(0. ..=256.).contains(&arguments) || arguments.fract() != 0. {
                    return Err("closed wrapper argument count outside budget".into());
                }
                for _ in 0..arguments as usize {
                    pop(&mut stack)?;
                }
                if op == "CallMethod" {
                    stack.push(None);
                }
            }
            "Return" if index + 1 == instructions.len() => {
                pop(&mut stack)?;
            }
            _ => {
                return Err(format!(
                    "nested function operation {op} has unproven capture independence"
                ));
            }
        }
    }
    if !stack.is_empty() {
        return Err("closed wrapper leaves unresolved operand state".into());
    }
    Ok(())
}
fn equals(lhs: &Value, rhs: &Value) -> Result<bool> {
    use Value::*;
    Ok(match (lhs,rhs) {
        (Bool(a), Number(b)) | (Number(b), Bool(a)) => (*a as u8 as f64)==*b,
        (Undefined,Null)|(Null,Undefined)=>true,
        (Undefined,Undefined)|(Null,Null)=>true,
        (Bool(a),Bool(b))=>a==b,(Number(a),Number(b))=>a==b,(String(a),String(b))=>a==b,(Object(a),Object(b))=>a==b,
        (External(_),_)|(_,External(_))=>return Err("equality of unresolved external binding".into()),
        (Null|Undefined,_)|(_,Null|Undefined)=>false,
        _=>return Err("Equals2 coercion for these operand types is not implemented; no false result substituted".into()),
    })
}
fn number(value: &Json, key: &str) -> Result<usize> {
    value[key]
        .as_u64()
        .and_then(|v| usize::try_from(v).ok())
        .ok_or_else(|| format!("invalid numeric action field {key}"))
}
fn string<'a>(value: &'a Json, key: &str) -> Result<&'a str> {
    value[key]
        .as_str()
        .ok_or_else(|| format!("invalid string action field {key}"))
}
fn constant(value: &Json) -> Result<Value> {
    match value {
        Json::String(v) => Ok(Value::String(v.clone())),
        Json::Null => Ok(Value::Null),
        _ => Err("unsupported dictionary constant kind".into()),
    }
}
fn operand_name(ins: &Json, frame: &mut Frame) -> Result<String> {
    if let Some(v) = ins.get("string") {
        constant(v)?.name()
    } else if let Some(v) = ins.get("dictionary_index") {
        let _ = v;
        constant(&ins["value"])?.name()
    } else {
        frame.pop()?.name()
    }
}

/// Execute source-verified frame-zero initializers and root actions. The global
/// screen manager is an unresolved binding until its original state is recovered.
/// A blocked report is not success and is never applied to a renderer scene.
pub fn execute_constructor(
    apt: &[u8],
    constants: &[u8],
    scene: &UiScene,
    high_def: bool,
    pal: bool,
) -> Result<Json> {
    execute_movie(apt, constants, scene, Some((high_def, pal)))
}

pub fn execute_screenmanager(apt: &[u8], constants: &[u8]) -> Result<Json> {
    let scene = crate::ui_assets::recover_script_movie(apt, constants)?;
    execute_movie(apt, constants, &scene, None)
}

fn execute_movie(
    apt: &[u8],
    constants: &[u8],
    scene: &UiScene,
    display_inputs: Option<(bool, bool)>,
) -> Result<Json> {
    execute_movie_state(apt, constants, scene, display_inputs).map(|(_, report)| report)
}

fn execute_movie_state(
    apt: &[u8],
    constants: &[u8],
    scene: &UiScene,
    display_inputs: Option<(bool, bool)>,
) -> Result<(Machine, Json)> {
    if scene.frame != 0
        || scene.inputs_sha256.get("apt") != Some(&sha256(apt))
        || scene.inputs_sha256.get("const") != Some(&sha256(constants))
    {
        return Err("constructor requires matching original frame-zero scene and bytes".into());
    }
    let mut machine = Machine {
        objects: vec![],
        trace: vec![],
        events: vec![],
        steps: 0,
        completed: 0,
        offset: 0,
        global: 0,
        root: 0,
        high_def: display_inputs.map(|v| v.0).unwrap_or(false),
        call_stack: vec![],
    };
    let global = machine.alloc("_global".into(), false)?;
    machine.global = global;
    let mut paths = BTreeMap::new();
    for node in &scene.nodes {
        let id = machine.alloc(format!("movie:{}", node.path), matches!(node.kind, 5 | 9))?;
        if paths.insert(node.path.clone(), id).is_some() {
            return Err("duplicate display instance path".into());
        }
        if node.path.is_empty() {
            machine.root = id;
        }
        if machine.objects[id].movie {
            machine.objects[id]
                .fields
                .insert("stop".into(), Value::Native("MovieClip.stop"));
            machine.objects[id]
                .fields
                .insert("__playing".into(), Value::Bool(true));
        }
        if let Some(field) = &node.text {
            machine.objects[id]
                .fields
                .insert("text".into(), Value::String(field.initial_text.clone()));
        }
    }
    if !paths.contains_key("") {
        return Err("missing root display instance".into());
    }
    for node in &scene.nodes {
        if let Some(name) = &node.name {
            let parent = *paths.get(&node.parent).ok_or("missing display parent")?;
            if machine.objects[parent]
                .fields
                .insert(name.clone(), Value::Object(paths[&node.path]))
                .is_some()
            {
                return Err("duplicate named display child".into());
            }
        }
    }
    let game = machine.alloc("Game".into(), false)?;
    machine.objects[game].strict_missing = true;
    machine.objects[game]
        .fields
        .insert("IsHighDef".into(), Value::Native("Game.IsHighDef"));
    machine.objects[global].fields.extend([
        ("Game".into(), Value::Object(game)),
        (
            "PALMode".into(),
            display_inputs
                .map(|v| Value::Bool(v.1))
                .unwrap_or(Value::External("PALMode".into())),
        ),
        (
            "ScreenManager".into(),
            Value::External("ScreenManager".into()),
        ),
        ("ASSetPropFlags".into(), Value::Native("ASSetPropFlags")),
    ]);
    if display_inputs.is_none() {
        machine.objects[global]
            .fields
            .insert("Game".into(), Value::External("Game".into()));
        machine.objects[global]
            .fields
            .insert("Flow".into(), Value::External("Flow".into()));
        let constructor = machine.alloc("MovieClip".into(), false)?;
        let prototype = machine.alloc("MovieClip.prototype".into(), false)?;
        machine.objects[prototype].strict_missing = true;
        machine.objects[constructor].native_callable = Some("MovieClip.constructor");
        machine.objects[constructor]
            .fields
            .insert("prototype".into(), Value::Object(prototype));
        machine.objects[global]
            .fields
            .insert("MovieClip".into(), Value::Object(constructor));
        let constructor = machine.alloc("Array".into(), false)?;
        let prototype = machine.alloc("Array.prototype".into(), false)?;
        machine.objects[prototype].strict_missing = true;
        machine.objects[constructor].native_callable = Some("Array.constructor");
        machine.objects[constructor]
            .fields
            .insert("prototype".into(), Value::Object(prototype));
        machine.objects[global]
            .fields
            .insert("Array".into(), Value::Object(constructor));
    }
    let root = machine.root;
    let mut frame = Frame {
        this: Value::Object(root),
        target: root,
        locals: BTreeMap::new(),
        registers: vec![Value::Undefined; 256],
        stack: vec![],
    };
    let mut blocks: Vec<_> = scene
        .action_blocks
        .iter()
        .filter(|a| a.frame == 0)
        .collect();
    let root_offset = scene
        .nodes
        .iter()
        .find(|node| node.path.is_empty())
        .ok_or("missing root node")?
        .character_offset;
    let initializer_count = if display_inputs.is_some() { 1 } else { 2 };
    if blocks.len() != initializer_count + 1
        || blocks.iter().any(|b| b.character != root_offset)
        || blocks.iter().filter(|b| b.kind == 8).count() != initializer_count
        || blocks.iter().filter(|b| b.kind == 1).count() != 1
    {
        return Err("bounded profile requires the observed root initializer count and one root frame-zero action block; child/action scheduling is unresolved".into());
    }
    blocks.sort_by_key(|a| (if a.kind == 8 { 0 } else { 1 }, a.control_offset));
    let mut source = Vec::new();
    let mut fault = None;
    for block in blocks {
        let actions = inspect_actions(apt, constants, block.action_offset)?;
        source.push(json!({"control_offset":block.control_offset,"action_offset":block.action_offset,"kind":block.kind,"decoded_actions_sha256":sha256(&serde_json::to_vec(&actions).map_err(|e|e.to_string())?)}));
        frame.stack.clear();
        if let Err(message) = machine.execute(&actions["body"], &mut frame, 0) {
            fault = Some(
                json!({"offset":machine.offset,"message":message,"call_stack":machine.call_stack}),
            );
            break;
        }
    }
    let objects:Vec<_>=machine.objects.iter().enumerate().map(|(id,o)|json!({"id":id,"name":o.name,"prototype":o.prototype,"fields":o.fields.iter().map(|(k,v)|(k,machine.describe(v))).collect::<BTreeMap<_,_>>(),"flags":o.flags,"array":o.array.as_ref().map(|elements|json!({"apt_type":14,"length":elements.len(),"elements":elements.iter().map(|value|machine.describe(value)).collect::<Vec<_>>() }))})).collect();
    let report = json!({"format":"skate2-bounded-apt-execution-v1","profile":if display_inputs.is_some(){"legal-screen"}else{"screen-manager"},"status":if fault.is_some(){"blocked"}else{"completed-bounded-script"},"apt_sha256":sha256(apt),"const_sha256":sha256(constants),"inputs":display_inputs.map(|(hd,pal)|json!({"high_def":hd,"pal":pal})),"fault":fault,"source_blocks":source,"instructions_attempted":machine.steps,"instructions_completed":machine.completed,"trace":machine.trace,"events":machine.events,"objects":objects,"constructor_complete":fault.is_none(),"renderer_submission":false,"original_runtime_parity":false,"full_game_boot":false,"limitation":"APT game-script subset only. Original lifecycle/host state is unresolved; unsupported methods stop without a dummy result. No blocked state is sent to a renderer."});
    Ok((machine, report))
}

/// Focused original callback test; explicitly separate from Flow lifecycle.
/// Uses verified native table inputs and definitions reached before the strict
/// helper stop. It never returns to or resumes that blocked constructor.
pub fn probe_template_registration(apt: &[u8], constants: &[u8], image: &[u8]) -> Result<Json> {
    let contract = crate::ui_native::inspect_flow(image)?;
    if sha256(apt) != "077bfcfb3bddd1f2b1f6bed2ff45e20e87d20440f5f0bb035505a875a6f3b792"
        || sha256(constants) != "39212f8ab2588ad6b8b7b7a9564888c8f0876d003bca10dfaeeb348f327ce445"
    {
        return Err("unrecognized helper for isolated original callback test".into());
    }
    let scene = crate::ui_assets::recover_script_movie(apt, constants)?;
    let (mut machine, setup) = execute_movie_state(apt, constants, &scene, None)?;
    if setup["fault"]["offset"] != 1168
        || setup["instructions_completed"] != 386
        || setup["constructor_complete"] != false
    {
        return Err("isolated template test requires the preserved Flow stop".into());
    }
    machine.steps = 0;
    machine.completed = 0;
    machine.trace.clear();
    machine.events.clear();
    machine.call_stack.clear();
    let global = Value::Object(machine.global);
    let wrapper_name = contract["template_callback"]
        .as_str()
        .and_then(|s| s.strip_prefix("_global."))
        .ok_or("unrecognized native callback path")?;
    let function = machine.get(&global, wrapper_name)?;
    let manager = machine.get(&global, "ScreenManager")?;
    let registry = machine.get(&manager, "mScreenTemplates")?;
    let mut tested = Vec::new();
    let mut omitted = Vec::new();
    let mut expected_records = BTreeMap::new();
    let mut record_ids = BTreeSet::new();
    for row in contract["templates"]
        .as_array()
        .ok_or("missing template table")?
    {
        let Some(url) = row["url_argument"].as_str() else {
            omitted.push(json!({"index":row["index"],"reason":"original null filename formatting unresolved"}));
            continue;
        };
        let name = string(row, "name")?;
        let kind = string(row, "screen_type_argument")?;
        let result = machine.invoke(
            function.clone(),
            global.clone(),
            vec![
                Value::String(name.into()),
                Value::String(url.into()),
                Value::String(kind.into()),
            ],
            machine.root,
            0,
            CallKind::Method,
        )?;
        if result != Value::Undefined {
            return Err("template wrapper unexpectedly returned a value".into());
        }
        let entry = machine.get(&registry, name)?;
        let id = entry.object()?;
        let object = &machine.objects[id];
        let expected = vec![
            Value::String(url.into()),
            Value::Number(0.),
            Value::Number(0.),
            Value::String(kind.into()),
        ];
        if object.array.as_ref() != Some(&expected)
            || object.prototype.is_some()
            || !record_ids.insert(id)
            || expected_records
                .insert(name.to_owned(), (id, expected.clone()))
                .is_some()
        {
            return Err("original callback produced an unexpected template record".into());
        }
        tested.push(json!({"index":row["index"],"name":name,"record":expected.iter().map(|v|machine.describe(v)).collect::<Vec<_>>(),"object":machine.describe(&entry),"apt_type":14,"prototype":object.prototype}));
    }
    // Recheck the complete registry after all calls, so aliasing or a later
    // callback mutating an earlier record cannot pass per-call assertions.
    let registry_object = &machine.objects[registry.object()?];
    if registry_object.array.as_deref() != Some(&[])
        || registry_object.fields.len() != expected_records.len()
    {
        return Err("isolated callback registry has unexpected storage".into());
    }
    for (name, (id, expected)) in &expected_records {
        if machine.get(&registry, name)? != Value::Object(*id)
            || machine.objects[*id].array.as_ref() != Some(expected)
            || machine.objects[*id].prototype.is_some()
        {
            return Err("isolated callback changed a previous template record".into());
        }
    }
    Ok(
        json!({"format":"skate2-isolated-template-callback-test-v2","status":"isolated-callbacks-completed","source_helper_stop":setup["fault"],"apt_sha256":sha256(apt),"const_sha256":sha256(constants),"native_contract":contract,"callback_cases":tested,"omitted_cases":omitted,"instructions_attempted":machine.steps,"instructions_completed":machine.completed,"trace":machine.trace,"events":machine.events,"registry_dense_length":machine.get(&registry,"length").map(|v|machine.describe(&v))?,"registry_named_entries":machine.objects[registry.object()?].fields.len(),"helper_constructor_resumed":false,"helper_constructor_complete":false,"native_flow_invoked":false,"native_flow_complete":false,"renderer_submission":false,"full_game_boot":false,"limitation":"Isolated calls to recovered original script wrappers with static native table arguments. The already-blocked helper is not resumed. Singleton/player lifecycle remains unresolved; formatter output follows static original-code evidence."}),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    fn machine() -> Machine {
        Machine {
            objects: vec![],
            trace: vec![],
            events: vec![],
            steps: 0,
            completed: 0,
            offset: 0,
            global: 0,
            root: 0,
            high_def: false,
            call_stack: vec![],
        }
    }
    fn frame(target: usize) -> Frame {
        Frame {
            this: Value::Object(target),
            target,
            locals: BTreeMap::new(),
            registers: vec![],
            stack: vec![],
        }
    }
    #[test]
    fn literal_array_order_and_named_properties_do_not_change_dense_length() {
        let mut m = machine();
        let mut f = frame(0);
        f.stack = vec![
            Value::String("kind".into()),
            Value::Number(0.),
            Value::Number(0.),
            Value::String("url".into()),
            Value::Number(4.),
        ];
        m.execute(
            &json!({"instructions":[{"offset":0,"operation":"InitArray"}]}),
            &mut f,
            0,
        )
        .unwrap();
        let value = f.pop().unwrap();
        let id = value.object().unwrap();
        assert_eq!(m.objects[id].prototype, None);
        assert_eq!(
            m.objects[id].array,
            Some(vec![
                Value::String("url".into()),
                Value::Number(0.),
                Value::Number(0.),
                Value::String("kind".into())
            ])
        );
        assert_eq!(m.get(&value, "length").unwrap(), Value::Number(4.));
        m.set(&value, "Template_Name".into(), Value::Bool(true))
            .unwrap();
        assert_eq!(m.get(&value, "Template_Name").unwrap(), Value::Bool(true));
        assert_eq!(m.get(&value, "length").unwrap(), Value::Number(4.));
        for name in [
            "0",
            "1name",
            "length",
            "push",
            "__proto__",
            "prototype",
            "constructor",
        ] {
            assert!(
                m.set(&value, name.into(), Value::Undefined).is_err(),
                "{name}"
            );
        }
        let before = m.objects.len();
        f.stack = vec![Value::Number(2.)];
        assert!(
            m.execute(
                &json!({"instructions":[{"offset":1,"operation":"InitArray"}]}),
                &mut f,
                0
            )
            .is_err()
        );
        assert_eq!(m.objects.len(), before);
    }
    #[test]
    fn zero_argument_arrays_have_distinct_identity_and_strict_storage() {
        let mut m = machine();
        m.alloc("global".into(), false).unwrap();
        let class = m.alloc("Array".into(), false).unwrap();
        let prototype = m.alloc("Array.prototype".into(), false).unwrap();
        m.objects[class].native_callable = Some("Array.constructor");
        m.objects[class]
            .fields
            .insert("prototype".into(), Value::Object(prototype));
        m.objects[0]
            .fields
            .insert("Array".into(), Value::Object(class));
        let body = json!({"end_offset":1,"instructions":[{"offset":0,"operation":"NewObject"}]});
        let mut ids = vec![];
        for _ in 0..2 {
            let mut f = frame(0);
            f.stack = vec![Value::Number(0.), Value::String("Array".into())];
            m.execute(&body, &mut f, 0).unwrap();
            let value = f.pop().unwrap();
            let id = value.object().unwrap();
            ids.push(id);
            assert_eq!(m.objects[id].array, Some(vec![]));
            assert_eq!(m.objects[id].prototype, Some(prototype));
            assert_eq!(m.get(&value, "length").unwrap(), Value::Number(0.));
            for name in ["0", "push", "unknown"] {
                assert!(m.get(&value, name).unwrap_err().contains("Array property"));
            }
            assert!(m.set(&value, "0".into(), Value::Bool(true)).is_err());
            assert!(m.set(&value, "length".into(), Value::Number(1.)).is_err());
            let mut delete_frame = frame(0);
            delete_frame.stack = vec![value, Value::String("length".into())];
            assert!(
                m.execute(
                    &json!({"instructions":[{"offset":1,"operation":"Delete"}]}),
                    &mut delete_frame,
                    0
                )
                .is_err()
            );
            assert!(m.objects[id].fields.is_empty());
        }
        assert_ne!(ids[0], ids[1]);
        let before = m.objects.len();
        let mut f = frame(0);
        f.stack = vec![
            Value::Number(3.),
            Value::Number(1.),
            Value::String("Array".into()),
        ];
        assert!(
            m.execute(&body, &mut f, 0)
                .unwrap_err()
                .contains("zero-argument")
        );
        assert_eq!(m.objects.len(), before);
        m.objects[0]
            .fields
            .insert("Alias".into(), Value::Object(class));
        f.stack = vec![Value::Number(0.), Value::String("Alias".into())];
        assert!(
            m.execute(&body, &mut f, 0)
                .unwrap_err()
                .contains("aliased Array")
        );
        assert_eq!(m.objects.len(), before);
    }
    fn closed_wrapper() -> Json {
        json!({"offset":10,"operation":"DefineFunction2","name":"","register_count":3,"flags":0x12a,"parameters":[{"name":"arg","register":2}],"body":{"initial_dictionary_indices":[0,1],"end_offset":18,"instructions":[
            {"offset":11,"operation":"PushRegister","value":2},
            {"offset":12,"operation":"PushOne"},
            {"offset":13,"operation":"PushRegister","value":1},
            {"offset":14,"operation":"DictionaryGetMember","dictionary_index":0,"constant_index":0,"value":"Service"},
            {"offset":15,"operation":"DictionaryPush","dictionary_index":1,"constant_index":1,"value":"method"},
            {"offset":16,"operation":"CallMethod"},
            {"offset":17,"operation":"Return"}]}})
    }
    #[test]
    fn closed_nested_wrapper_uses_only_explicit_registers_and_receiver() {
        let wrapper = closed_wrapper();
        verify_closed_wrapper(&wrapper).unwrap();
        let mut m = machine();
        m.alloc("global".into(), false).unwrap();
        let service = m.alloc("service".into(), false).unwrap();
        m.objects[service]
            .fields
            .insert("method".into(), Value::External("Service.method".into()));
        m.objects[0]
            .fields
            .insert("Service".into(), Value::Object(service));
        let mut f = frame(0);
        f.locals.insert("capture".into(), Value::Bool(true));
        m.execute(
            &json!({"initial_dictionary_indices":[0,1],"instructions":[wrapper]}),
            &mut f,
            1,
        )
        .unwrap();
        let function = f.pop().unwrap();
        assert!(
            m.invoke(
                function,
                Value::Null,
                vec![Value::Number(7.)],
                0,
                0,
                CallKind::Method
            )
            .unwrap_err()
            .contains("Service.method")
        );
        let call = m.events.last().unwrap();
        assert_eq!(call["arguments"], json!([7.]));
        assert_eq!(call["this"]["object"], service);
        assert_eq!(call["continued"], false);
    }
    #[test]
    fn nested_scope_and_implicit_this_reads_are_rejected_before_definition() {
        for operation in [
            "PushThis",
            "PushThisVariable",
            "GetVariable",
            "DefineLocal",
            "StoreRegister",
            "Branch",
            "DefineFunction2",
            "CallFunction",
        ] {
            let mut wrapper = closed_wrapper();
            wrapper["body"]["instructions"][0]["operation"] = json!(operation);
            assert!(verify_closed_wrapper(&wrapper).is_err(), "{operation}");
        }
        for register in [0, 3, 99] {
            let mut wrapper = closed_wrapper();
            wrapper["body"]["instructions"][0]["value"] = json!(register);
            assert!(verify_closed_wrapper(&wrapper).is_err());
        }
        for register in [0, 1, 99] {
            let mut wrapper = closed_wrapper();
            wrapper["parameters"][0]["register"] = json!(register);
            assert!(verify_closed_wrapper(&wrapper).is_err());
        }
        let mut wrapper = closed_wrapper();
        wrapper["body"]["instructions"][4]["value"] = json!("");
        assert!(
            verify_closed_wrapper(&wrapper)
                .unwrap_err()
                .contains("implicit this")
        );
        let mut m = machine();
        let mut f = frame(0);
        assert!(
            m.execute(
                &json!({"initial_dictionary_indices":[0,1],"instructions":[wrapper]}),
                &mut f,
                1
            )
            .is_err()
        );
        assert!(m.objects.is_empty());
    }
    #[test]
    fn undefined_target_binding_does_not_fall_back_to_global() {
        let mut m = machine();
        m.alloc("global".into(), false).unwrap();
        let target = m.alloc("movie".into(), true).unwrap();
        m.objects[0].fields.insert("x".into(), Value::Bool(true));
        m.objects[target]
            .fields
            .insert("x".into(), Value::Undefined);
        assert_eq!(m.variable(&frame(target), "x").unwrap(), Value::Undefined);
        m.objects[target].fields.remove("x");
        assert_eq!(m.variable(&frame(target), "x").unwrap(), Value::Bool(true));
    }
    #[test]
    fn original_pop_stops_at_action_floor_without_inventing_values() {
        let mut m = machine();
        let mut f = frame(0);
        let body = json!({"end_offset":4,"instructions":[{"offset":0,"operation":"Pop"},{"offset":1,"operation":"PushTrue"},{"offset":2,"operation":"Pop"},{"offset":3,"operation":"Pop"}]});
        assert_eq!(m.execute(&body, &mut f, 0).unwrap(), Value::Undefined);
        assert!(f.stack.is_empty());
        assert_eq!(m.completed, 4);
        assert_eq!(
            m.events
                .iter()
                .map(|v| v["removed"].as_bool().unwrap())
                .collect::<Vec<_>>(),
            vec![false, true, false]
        );
        assert!(
            f.pop().is_err(),
            "operand-consuming operations remain strict"
        );
        assert!(
            m.execute(&body, &mut f, 1)
                .unwrap_err()
                .contains("original absolute stack depth")
        );
    }
    #[test]
    fn skipped_dictionary_and_function_capture_fail_closed() {
        let mut m = machine();
        let body = json!({"initial_dictionary_indices":[0],"end_offset":4,"instructions":[
            {"offset":0,"operation":"Branch","target_offset":2},
            {"offset":1,"operation":"DefineDictionary","constant_indices":[1]},
            {"offset":2,"operation":"DictionaryPush","dictionary_index":0,"constant_index":1,"value":"wrong"},
            {"offset":3,"operation":"End"}]});
        let mut f = frame(0);
        assert!(
            m.execute(&body, &mut f, 0)
                .unwrap_err()
                .contains("executed dictionary differs")
        );
        assert!(f.stack.is_empty());
        let body = json!({"end_offset":1,"instructions":[{"offset":0,"operation":"DefineFunction2","body":{"initial_dictionary_indices":[1]}}]});
        assert!(
            m.execute(&body, &mut f, 0)
                .unwrap_err()
                .contains("dictionary capture differs")
        );
        assert!(m.objects.is_empty());
    }
    #[test]
    fn script_callfunction_requires_recovered_receiver_binding() {
        let mut m = machine();
        m.alloc("global".into(), false).unwrap();
        let target = m.alloc("movie".into(), true).unwrap();
        let function = m.alloc("function".into(), false).unwrap();
        m.objects[target]
            .fields
            .insert("f".into(), Value::Object(function));
        let mut f = frame(target);
        f.stack = vec![Value::Number(0.), Value::String("f".into())];
        let body = json!({"end_offset":1,"instructions":[{"offset":0,"operation":"CallFunction"}]});
        assert!(
            m.execute(&body, &mut f, 0)
                .unwrap_err()
                .contains("receiver binding is unresolved")
        );
        assert!(m.events.is_empty());
    }
    #[test]
    fn extends_records_super_and_unknown_parent_call_stops() {
        let mut m = machine();
        let base = m.alloc("MovieClip".into(), false).unwrap();
        let base_proto = m.alloc("MovieClip.prototype".into(), false).unwrap();
        m.objects[base]
            .fields
            .insert("prototype".into(), Value::Object(base_proto));
        m.objects[base].external_callable = Some("MovieClip.constructor".into());
        let child = m.alloc("derived".into(), false).unwrap();
        m.objects[child].function_target = Some(0);
        m.objects[child].function = Some(
            json!({"offset":10,"register_count":3,"flags":281,"parameters":[],"body":{"end_offset":16,"instructions":[
            {"offset":11,"operation":"PushZero"},{"offset":12,"operation":"PushRegister","value":2},
            {"offset":13,"operation":"PushUndefined"},{"offset":14,"operation":"CallMethodPop"},{"offset":15,"operation":"PushTrue"}]}}),
        );
        let mut f = frame(0);
        f.stack = vec![Value::Object(child), Value::Object(base)];
        m.execute(
            &json!({"end_offset":1,"instructions":[{"offset":0,"operation":"Extends"}]}),
            &mut f,
            0,
        )
        .unwrap();
        let proto = m
            .get(&Value::Object(child), "prototype")
            .unwrap()
            .object()
            .unwrap();
        assert_eq!(m.objects[proto].prototype, Some(base_proto));
        assert_eq!(m.objects[child].super_constructor, Some(base));
        let instance = m.alloc("instance:derived".into(), false).unwrap();
        m.objects[instance].prototype = Some(proto);
        assert!(
            m.invoke(
                Value::Object(child),
                Value::Object(instance),
                vec![],
                0,
                0,
                CallKind::Method
            )
            .unwrap_err()
            .contains("outside verified NewObject constructor scope")
        );
        m.objects[instance].constructing = true;
        assert!(
            m.invoke(
                Value::Object(child),
                Value::Object(instance),
                vec![],
                0,
                0,
                CallKind::Method
            )
            .unwrap_err()
            .contains("outside verified NewObject constructor scope")
        );
        assert!(
            m.invoke(
                Value::Object(child),
                Value::Object(instance),
                vec![],
                0,
                0,
                CallKind::Constructor
            )
            .unwrap_err()
            .contains("MovieClip.constructor")
        );
        assert_eq!(m.offset, 14);
        assert_eq!(m.events.last().unwrap()["continued"], false);
        assert_eq!(m.events.last().unwrap()["this"]["object"], proto);

        m.objects[base].external_callable = None;
        m.objects[base].native_callable = Some("MovieClip.constructor");
        m.call_stack.clear();
        m.objects[0]
            .fields
            .insert("derived".into(), Value::Object(child));
        let objects_before = m.objects.len();
        let mut f = frame(0);
        f.stack = vec![Value::Number(0.), Value::String("derived".into())];
        m.execute(
            &json!({"end_offset":21,"instructions":[{"offset":20,"operation":"NewObject"}]}),
            &mut f,
            0,
        )
        .unwrap();
        let result = f.pop().unwrap().object().unwrap();
        assert_eq!(m.objects.len(), objects_before + 1);
        assert!(!m.objects[result].constructing);
        assert!(!m.objects[result].movie);
        assert_eq!(m.objects[result].prototype, Some(proto));
        let parent = m
            .events
            .iter()
            .rev()
            .find(|event| event["name"] == "MovieClip.constructor")
            .unwrap();
        assert_eq!(parent["this"]["object"], proto);
        assert_eq!(parent["arguments"], json!([]));
    }
    #[test]
    fn movieclip_parent_contract_rejects_unverified_receivers_and_arguments() {
        let mut m = machine();
        let receiver = m.alloc("ordinary object".into(), false).unwrap();
        assert!(
            m.native("MovieClip.constructor", Value::Object(receiver), vec![])
                .is_err()
        );
        let constructor = m.alloc("other class".into(), false).unwrap();
        m.objects[receiver].super_constructor = Some(constructor);
        assert!(
            m.native("MovieClip.constructor", Value::Object(receiver), vec![])
                .is_err()
        );
        m.objects[constructor].native_callable = Some("MovieClip.constructor");
        assert!(
            m.native("MovieClip.constructor", Value::Object(receiver), vec![])
                .is_err()
        );
        m.objects[receiver].apt_prototype = true;
        assert!(
            m.native(
                "MovieClip.constructor",
                Value::Object(receiver),
                vec![Value::Null]
            )
            .is_err()
        );
        assert_eq!(
            m.native("MovieClip.constructor", Value::Object(receiver), vec![])
                .unwrap(),
            Value::Undefined
        );
        assert!(m.objects[receiver].fields.is_empty());
        assert_eq!(m.objects.len(), 2);
    }
    #[test]
    fn unsupported_coercions_and_scope_writes_fail_closed() {
        assert!(equals(&Value::Number(1.), &Value::String("1".into())).is_err());
        assert!(equals(&Value::Bool(true), &Value::String("1".into())).is_err());
        assert!(equals(&Value::Bool(true), &Value::Number(1.)).unwrap());
        assert!(equals(&Value::Null, &Value::Undefined).unwrap());
        assert!(!equals(&Value::Bool(false), &Value::Bool(true)).unwrap());
        assert!(Value::External("unknown".into()).truth().is_err());
        let mut m = machine();
        m.alloc("global".into(), false).unwrap();
        let mut f = Frame {
            this: Value::Object(0),
            target: 0,
            locals: BTreeMap::new(),
            registers: vec![],
            stack: vec![Value::String("scope".into()), Value::Bool(true)],
        };
        let body = json!({"end_offset":1,"instructions":[{"offset":0,"operation":"SetVariable"}]});
        assert!(
            m.execute(&body, &mut f, 0)
                .unwrap_err()
                .contains("unsupported APT operation SetVariable")
        );
        assert!(f.locals.is_empty());
        assert_eq!(f.stack.len(), 2);
    }
    #[test]
    fn invalid_preload_and_unknown_host_property_are_errors() {
        let mut m = machine();
        let id = m.alloc("function".into(), false).unwrap();
        m.objects[id].function_target = Some(0);
        m.objects[id].function = Some(json!({"register_count":0,"flags":297}));
        assert!(
            m.invoke(
                Value::Object(id),
                Value::Object(id),
                vec![],
                0,
                0,
                CallKind::Method
            )
            .unwrap_err()
            .contains("preload register")
        );
        m.objects[id].strict_missing = true;
        assert!(
            m.get(&Value::Object(id), "unknown")
                .unwrap_err()
                .contains("unresolved host property")
        );
    }
    #[test]
    fn explicit_hd_input_is_used_only_by_known_native_query() {
        for hd in [false, true] {
            let mut m = machine();
            m.high_def = hd;
            assert_eq!(
                m.native("Game.IsHighDef", Value::Null, vec![]).unwrap(),
                Value::Bool(hd)
            );
            assert!(m.native("Game.Unknown", Value::Null, vec![]).is_err());
        }
    }
    #[test]
    fn unresolved_call_never_runs_following_side_effects() {
        let mut m = Machine {
            objects: vec![],
            trace: vec![],
            events: vec![],
            steps: 0,
            completed: 0,
            offset: 0,
            global: 0,
            root: 0,
            high_def: false,
            call_stack: vec![],
        };
        m.alloc("global".into(), false).unwrap();
        let mut frame = Frame {
            this: Value::Object(0),
            target: 0,
            locals: BTreeMap::new(),
            registers: vec![],
            stack: vec![
                Value::Number(0.),
                Value::External("MissingService".into()),
                Value::String("run".into()),
            ],
        };
        let body = json!({"end_offset":3,"instructions":[{"offset":0,"operation":"CallMethodPop"},{"offset":1,"operation":"PushTrue"},{"offset":2,"operation":"End"}]});
        assert!(
            m.execute(&body, &mut frame, 0)
                .unwrap_err()
                .contains("unresolved external call")
        );
        assert_eq!(m.steps, 1);
        assert_eq!(m.events[0]["continued"], false);
        assert!(frame.stack.is_empty());
    }
    #[test]
    fn arguments_pop_in_original_left_to_right_order() {
        let mut f = Frame {
            this: Value::Null,
            target: 0,
            locals: BTreeMap::new(),
            registers: vec![],
            stack: vec![
                Value::String("second".into()),
                Value::String("first".into()),
                Value::Number(2.),
            ],
        };
        assert_eq!(
            f.arguments().unwrap(),
            vec![
                Value::String("first".into()),
                Value::String("second".into())
            ]
        );
    }
}
