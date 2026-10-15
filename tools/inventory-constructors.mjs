// SPDX-License-Identifier: MIT
// Development metadata only. This does not execute or certify any constructor.
import fs from 'node:fs';
import crypto from 'node:crypto';
import assert from 'node:assert/strict';
import {validatePrivateOutput, writePrivateReport} from './analysis-private-output.mjs';

const [output] = process.argv.slice(2);
if (!output || !output.endsWith('.json')) throw new Error('usage: node tools/inventory-constructors.mjs private/new-inventory.json');
const spec = output.slice(0, -5) + '.spec';
validatePrivateOutput(output);
validatePrivateOutput(spec);
const input = 'private/images/skate2-rust.bin';
const image = fs.readFileSync(input);
const hash = bytes => crypto.createHash('sha256').update(bytes).digest('hex');
const imageHash = hash(image);
assert.equal(imageHash, 'de86d0d44ba52271f884d8c17557332757f3589431e7b9c330dd7bfd9c1f8e11');
const base = 0x82000000;
const hex = n => n.toString(16).padStart(8, '0');
const pe = image.readUInt32LE(0x3c);
assert.equal(image.readUInt32LE(pe), 0x4550);
assert.equal(image.readUInt16LE(pe + 24), 0x10b);
const sectionCount = image.readUInt16LE(pe + 6);
const sectionTable = pe + 24 + image.readUInt16LE(pe + 20);
const code = [];
for (let i = 0; i < sectionCount; i++) {
    const s = sectionTable + i * 40;
    if (!(image.readUInt32LE(s + 36) & 0x20000000)) continue;
    const start = base + image.readUInt32LE(s + 12);
    const end = start + image.readUInt32LE(s + 8);
    assert(start >= base && end > start && end <= base + image.length);
    code.push({start, end});
}
const inCode = (start, bytes) => code.some(s => start >= s.start && start + bytes <= s.end);
const directory = image.readUInt32LE(pe + 24 + 96 + 3 * 8);
const directorySize = image.readUInt32LE(pe + 24 + 100 + 3 * 8);
assert(directorySize % 8 === 0 && directory + directorySize <= image.length);
const unwind = new Map();
for (let p = directory; p < directory + directorySize; p += 8) {
    const start = image.readUInt32BE(p);
    const packed = image.readUInt32BE(p + 4);
    const bytes = ((packed >>> 8) & 0x3fffff) * 4;
    if (start % 4 || !bytes || !inCode(start, bytes)) continue;
    if (unwind.has(start)) assert.equal(unwind.get(start), bytes);
    unwind.set(start, bytes);
}

function range(start) {
    if (unwind.has(start)) return {bytes:unwind.get(start), basis:'exact-unwind-entry'};
    // Only a straight-line leaf terminating at BLR or an unconditional tail
    // branch can supply an extent without unwind metadata. Calls, conditional
    // branches and other indirect control flow make the range unresolved.
    for (let count = 1; count <= 256 && inCode(start, count * 4); count++) {
        const word = image.readUInt32BE(start - base + (count - 1) * 4);
        if (word === 0x4e800020 || ((word >>> 26) === 18 && !(word & 1))) {
            return {bytes:count * 4, basis:'straight-line-leaf-through-first-terminal'};
        }
        if ([16, 18, 19].includes(word >>> 26)) return null;
    }
    return null;
}

const begin = 0x82d10010, end = 0x82d29cb0;
const entries = [], unique = new Map();
let nulls = 0, sentinels = 0;
for (let slot = begin; slot < end; slot += 4) {
    const address = image.readUInt32BE(slot - base);
    if (address === 0) { nulls++; continue; }
    if (address === 0xffffffff) { sentinels++; continue; }
    assert(address % 4 === 0 && inCode(address, 4), `Invalid constructor target ${hex(address)}`);
    const selected = range(address);
    const entry = {ordinal:entries.length, table_slot:hex(slot), address:hex(address), ...selected};
    if (selected) entry.sha256 = hash(image.subarray(address - base, address - base + selected.bytes));
    entries.push(entry);
    if (selected && !unique.has(address)) unique.set(address, entry);
}
writePrivateReport(output, JSON.stringify({schema_version:1,
    scope:'Static constructor extent inventory only; not translated, compiled, executed or complete game coverage',
    image:input, image_sha256:imageHash, table:{begin:hex(begin),end:hex(end),sha256:hash(image.subarray(begin-base,end-base)),nulls,sentinels},
    range_policy:'Prefer exact unwind extent; otherwise only a straight-line leaf through its first terminal. Unresolved ranges are not guessed.',
    constructor_count:entries.length, distinct_resolved_ranges:unique.size,
    unresolved_count:entries.filter(e => !e.bytes).length, entries}, null, 2) + '\n');
writePrivateReport(spec, [...unique.values()].map(e => `${e.address} ${e.bytes / 4}`).join('\n') + '\n');
console.log(JSON.stringify({constructors:entries.length,resolved:unique.size,unresolved:entries.filter(e=>!e.bytes).length,output,spec}));
