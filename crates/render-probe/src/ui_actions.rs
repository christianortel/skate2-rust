//! Bounded big-endian APT action inspection. Never executes bytecode.
//! Opcode/layout research: LibreSAGE/AptTools 7b6d499340181d15e484b58c0fc78b14215a5455.
//! Its little-endian reader is not used; this decoder reads the supplied Xbox data.
use crate::{Result, sha256};
use serde_json::{Value, json};
use std::collections::BTreeSet;

struct Reader<'a>(&'a [u8]);
impl Reader<'_> {
    fn bytes(&self, at: usize, n: usize) -> Result<&[u8]> {
        self.0
            .get(at..at.checked_add(n).ok_or("action offset overflow")?)
            .ok_or_else(|| format!("truncated action data at {at:#x}"))
    }
    fn u32(&self, at: usize) -> Result<usize> {
        Ok(u32::from_be_bytes(self.bytes(at, 4)?.try_into().unwrap()) as usize)
    }
    fn u16(&self, at: usize) -> Result<u16> {
        Ok(u16::from_be_bytes(self.bytes(at, 2)?.try_into().unwrap()))
    }
    fn text(&self, at: usize) -> Result<String> {
        let tail = self.0.get(at..).ok_or("invalid action string offset")?;
        let n = tail
            .iter()
            .take(65537)
            .position(|b| *b == 0)
            .ok_or("unbounded action string")?;
        Ok(tail[..n].iter().map(|b| char::from(*b)).collect())
    }
}
fn simple(op: u8) -> Option<&'static str> {
    Some(match op {
        0 => "End",
        4 => "NextFrame",
        5 => "PreviousFrame",
        6 => "Play",
        7 => "Stop",
        0x0a => "Add",
        0x0b => "Subtract",
        0x0c => "Multiply",
        0x0d => "Divide",
        0x0e => "Equals",
        0x0f => "Less",
        0x10 => "And",
        0x11 => "Or",
        0x12 => "Not",
        0x17 => "Pop",
        0x1c => "GetVariable",
        0x1d => "SetVariable",
        0x20 => "SetTarget2",
        0x21 => "StringAdd",
        0x22 => "GetProperty",
        0x23 => "SetProperty",
        0x3a => "Delete",
        0x3b => "Delete2",
        0x3c => "DefineLocal",
        0x3d => "CallFunction",
        0x3e => "Return",
        0x40 => "NewObject",
        0x41 => "DefineLocal2",
        0x42 => "InitArray",
        0x43 => "InitObject",
        0x44 => "TypeOf",
        0x47 => "Add2",
        0x48 => "Less2",
        0x49 => "Equals2",
        0x4a => "ToNumber",
        0x4b => "ToString",
        0x4c => "Duplicate",
        0x4d => "Swap",
        0x4e => "GetMember",
        0x4f => "SetMember",
        0x50 => "Increment",
        0x51 => "Decrement",
        0x52 => "CallMethod",
        0x53 => "NewMethod",
        0x54 => "InstanceOf",
        0x56 => "PushThis",
        0x58 => "PushGlobal",
        0x59 => "PushZero",
        0x5a => "PushOne",
        0x5b => "CallFunctionPop",
        0x5c => "CallFunctionSetVariable",
        0x5d => "CallMethodPop",
        0x5e => "CallMethodSetVariable",
        0x66 => "StrictEquals",
        0x67 => "Greater",
        0x69 => "Extends",
        0x70 => "PushThisVariable",
        0x71 => "PushGlobalVariable",
        0x72 => "PushZeroSetVariable",
        0x73 => "PushTrue",
        0x74 => "PushFalse",
        0x75 => "PushNull",
        0x76 => "PushUndefined",
        _ => return None,
    })
}
struct Decoder<'a> {
    r: Reader<'a>,
    constants: Vec<Value>,
    instructions: usize,
}
impl Decoder<'_> {
    fn stream(
        &mut self,
        start: usize,
        end: Option<usize>,
        mut pool: Vec<usize>,
        depth: usize,
    ) -> Result<Value> {
        if depth > 16 {
            return Err("action nesting exceeds budget".into());
        }
        let initial_pool = pool.clone();
        let mut cursor = start;
        let mut instructions = Vec::new();
        let mut boundaries = BTreeSet::new();
        let mut branches = Vec::new();
        loop {
            if end == Some(cursor) {
                break;
            }
            if end.is_some_and(|end| cursor > end) {
                return Err("action instruction crosses function end".into());
            }
            self.instructions += 1;
            if self.instructions > 65536 {
                return Err("action instruction budget exceeded".into());
            }
            let at = cursor;
            boundaries.insert(at);
            let op = self.r.bytes(cursor, 1)?[0];
            cursor += 1;
            let mut value = json!({"offset":at,"opcode":op});
            if let Some(name) = simple(op) {
                value["operation"] = json!(name);
            } else {
                match op {
                    0x83 => {
                        cursor = cursor.next_multiple_of(4);
                        value["operation"] = json!("GetUrl");
                        value["url"] = json!(self.r.text(self.r.u32(cursor)?)?);
                        value["target"] = json!(self.r.text(self.r.u32(cursor + 4)?)?);
                        cursor += 8;
                    }
                    0xa1 | 0xa4..=0xa7 => {
                        cursor = cursor.next_multiple_of(4);
                        let pointer = self.r.u32(cursor)?;
                        cursor += 4;
                        value["operation"] = json!(match op {
                            0xa1 => "PushString",
                            0xa4 => "StringGetVariable",
                            0xa5 => "StringGetMember",
                            0xa6 => "StringSetVariable",
                            _ => "StringSetMember",
                        });
                        value["string_offset"] = json!(pointer);
                        value["string"] = json!(self.r.text(pointer)?);
                    }
                    0xa2 | 0xa3 | 0xae..=0xb3 => {
                        let index = if op == 0xa3 {
                            let n = self.r.u16(cursor)? as usize;
                            cursor += 2;
                            n
                        } else {
                            let n = self.r.bytes(cursor, 1)?[0] as usize;
                            cursor += 1;
                            n
                        };
                        let constant = *pool
                            .get(index)
                            .ok_or("dictionary reference before valid dictionary")?;
                        value["operation"] = json!(match op {
                            0xa2 | 0xa3 => "DictionaryPush",
                            0xae => "DictionaryGetVariable",
                            0xaf => "DictionaryGetMember",
                            0xb0 => "DictionaryCallFunctionPop",
                            0xb1 => "DictionaryCallFunctionSetVariable",
                            0xb2 => "DictionaryCallMethodPop",
                            _ => "DictionaryCallMethodSetVariable",
                        });
                        value["dictionary_index"] = json!(index);
                        value["constant_index"] = json!(constant);
                        value["value"] = self
                            .constants
                            .get(constant)
                            .ok_or("constant index outside table")?
                            .clone();
                    }
                    0x88 | 0x96 => {
                        cursor = cursor.next_multiple_of(4);
                        let n = self.r.u32(cursor)?;
                        let table = self.r.u32(cursor + 4)?;
                        cursor += 8;
                        if n > 65536 {
                            return Err("action pool count exceeds budget".into());
                        }
                        self.r.bytes(table, n * 4)?;
                        let mut indices = Vec::new();
                        for i in 0..n {
                            let ix = self.r.u32(table + i * 4)?;
                            if ix >= self.constants.len() {
                                return Err("constant pool item outside table".into());
                            }
                            indices.push(ix);
                        }
                        value["operation"] = json!(if op == 0x88 {
                            "DefineDictionary"
                        } else {
                            "PushPool"
                        });
                        value["constant_indices"] = json!(indices);
                        if op == 0x88 {
                            pool = indices;
                        }
                    }
                    0x99 | 0x9d | 0xb8 => {
                        cursor = cursor.next_multiple_of(4);
                        let delta = self.r.u32(cursor)? as u32 as i32;
                        cursor += 4;
                        let target = (cursor as i64)
                            .checked_add(delta as i64)
                            .filter(|v| *v >= 0)
                            .ok_or("negative branch target")?
                            as usize;
                        branches.push(target);
                        value["operation"] = json!(match op {
                            0x99 => "Branch",
                            0x9d => "BranchIfTrue",
                            _ => "BranchIfFalse",
                        });
                        value["target_offset"] = json!(target);
                    }
                    0x8e | 0x9b => {
                        cursor = cursor.next_multiple_of(4);
                        let name = self.r.text(self.r.u32(cursor)?)?;
                        let n = self.r.u32(cursor + 4)?;
                        let is_function2 = op == 0x8e;
                        let registers = if is_function2 {
                            self.r.u16(cursor + 8)?
                        } else {
                            0
                        };
                        let flags = if is_function2 {
                            self.r.u16(cursor + 10)?
                        } else {
                            0
                        };
                        let params = self.r.u32(cursor + if is_function2 { 12 } else { 8 })?;
                        let size = self.r.u32(cursor + if is_function2 { 16 } else { 12 })?;
                        if n > 256 || size > 1024 * 1024 {
                            return Err("action function budget exceeded".into());
                        }
                        let markers = cursor + if is_function2 { 20 } else { 16 };
                        if self.r.u32(markers)? != 0x98765432
                            || self.r.u32(markers + 4)? != 0x12345678
                        {
                            return Err("unexpected function scratch markers".into());
                        }
                        let mut parameters = Vec::new();
                        for i in 0..n {
                            let register = if is_function2 {
                                self.r.u32(params + i * 8)?
                            } else {
                                0
                            };
                            let name_at = if is_function2 {
                                params + i * 8 + 4
                            } else {
                                params + i * 4
                            };
                            parameters.push(json!({"register":register,"name":self.r.text(self.r.u32(name_at)?)?}));
                        }
                        cursor += if is_function2 { 28 } else { 24 };
                        let function_end =
                            cursor.checked_add(size).ok_or("function size overflow")?;
                        self.r.bytes(cursor, size)?;
                        value["operation"] = json!(if is_function2 {
                            "DefineFunction2"
                        } else {
                            "DefineFunction"
                        });
                        value["name"] = json!(name);
                        value["register_count"] = json!(registers);
                        value["flags"] = json!(flags);
                        value["parameters"] = json!(parameters);
                        value["body"] =
                            self.stream(cursor, Some(function_end), pool.clone(), depth + 1)?;
                        cursor = function_end;
                    }
                    0xb5 | 0xb9 => {
                        value["operation"] = json!(if op == 0xb5 {
                            "PushByte"
                        } else {
                            "PushRegister"
                        });
                        value["value"] = json!(self.r.bytes(cursor, 1)?[0]);
                        cursor += 1;
                    }
                    0xb6 => {
                        value["operation"] = json!("PushWord");
                        value["value"] = json!(self.r.u16(cursor)?);
                        cursor += 2;
                    }
                    0xb4 | 0xb7 => {
                        value["operation"] = json!(if op == 0xb4 {
                            "PushFloatBits"
                        } else {
                            "PushDword"
                        });
                        value["big_endian_bits"] = json!(self.r.u32(cursor)?);
                        cursor += 4;
                    }
                    0x81 | 0x87 => {
                        cursor = cursor.next_multiple_of(4);
                        value["operation"] = json!(if op == 0x81 {
                            "GotoFrame"
                        } else {
                            "StoreRegister"
                        });
                        value["value"] = json!(self.r.u32(cursor)?);
                        cursor += 4;
                    }
                    _ => {
                        return Err(format!(
                            "unsupported action opcode {op:#x} at {at:#x}; nothing executed"
                        ));
                    }
                }
            }
            value["next_offset"] = json!(cursor);
            instructions.push(value);
            if op == 0 && end.is_none() {
                break;
            }
        }
        boundaries.insert(cursor);
        if branches.iter().any(|target| !boundaries.contains(target)) {
            return Err("action branch does not land on instruction boundary".into());
        }
        Ok(
            json!({"start_offset":start,"end_offset":cursor,"initial_dictionary_indices":initial_pool,"instructions":instructions}),
        )
    }
}
pub fn inspect_actions(apt: &[u8], constant_bytes: &[u8], start: usize) -> Result<Value> {
    let c = Reader(constant_bytes);
    if c.bytes(0, 20)? != b"Apt constant file\x1a\0\0" {
        return Err("unsupported APT constant header".into());
    }
    let n = c.u32(24)?;
    let table = c.u32(28)?;
    if n > 65536 {
        return Err("constant table budget exceeded".into());
    }
    c.bytes(table, n * 8)?;
    let mut constants = Vec::new();
    for i in 0..n {
        let at = table + i * 8;
        let kind = c.u32(at)?;
        let data = c.u32(at + 4)?;
        constants.push(match kind {
            1 => json!(c.text(data)?),
            3 => Value::Null,
            4..=8 => json!({"kind":kind,"bits":data}),
            _ => return Err("unsupported APT constant kind".into()),
        });
    }
    let body = Decoder {
        r: Reader(apt),
        constants: constants.clone(),
        instructions: 0,
    }
    .stream(start, None, Vec::new(), 0)?;
    Ok(
        json!({"format":"skate2-apt-action-inspection-v1","apt_sha256":sha256(apt),"const_sha256":sha256(constant_bytes),"constants":constants,"body":body,"executed":false,"limitation":"Static action structure only; engine property/native-call behavior and runtime state are not implemented."}),
    )
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn unknown_opcode_and_branch_into_payload_fail_closed() {
        let constants = b"Apt constant file\x1a\0\0\0\0\0\0\0\0\0\0\0\0\0\x20";
        assert!(inspect_actions(&[0xff], constants, 0).is_err());
        assert!(
            inspect_actions(&[0x99, 0, 0, 0, 0xff, 0xff, 0xff, 0xfa, 0], constants, 0).is_err()
        );
        assert_eq!(
            inspect_actions(&[7, 0], constants, 0).unwrap()["body"]["instructions"][0]["operation"],
            "Stop"
        );
    }
}
