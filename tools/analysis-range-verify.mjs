// SPDX-License-Identifier: MIT
// Validate bounded disassembly bytes/range hashes without requiring an AOT implementation.
import fs from 'node:fs';
import crypto from 'node:crypto';
import {validatePrivateOutput, writePrivateReport} from './analysis-private-output.mjs';

const [imagePath, baseText, outputPath, ...evidencePaths] = process.argv.slice(2);
if (!outputPath || !evidencePaths.length) throw new Error('Usage: node analysis-range-verify.mjs image.bin 0xBASE private/output.json evidence.txt [...]');
validatePrivateOutput(outputPath);
const base = Number(baseText);
if (!Number.isSafeInteger(base) || base < 0 || base > 0xffffffff) throw new Error('Invalid 32-bit image base');
const image = fs.readFileSync(imagePath);
if (base + image.length > 0x100000000) throw new Error('Image exceeds 32-bit address space');
const hash = bytes => crypto.createHash('sha256').update(bytes).digest('hex');
const format = value => '0x' + value.toString(16).padStart(8, '0');
const read = (address, length) => {
    const offset = address - base;
    if (!Number.isSafeInteger(length) || length <= 0 || offset < 0 || offset + length > image.length) throw new Error('Disassembly range exceeds mapped image');
    return image.subarray(offset, offset + length);
};
const functions = [], words = new Map(), mismatches = [], edges = [];
for (const evidencePath of evidencePaths) {
    const evidence = fs.readFileSync(evidencePath, 'utf8');
    for (const [, addressText, sizeText, expected] of evidence.matchAll(/^function=([0-9a-f]{8}) bytes=(\d+) sha256=([0-9a-f]{64})$/gm)) {
        const address = Number.parseInt(addressText, 16), size = Number(sizeText);
        const actual = hash(read(address, size));
        functions.push({address:format(address), bytes:size, sha256:actual, matches:actual === expected});
        if (actual !== expected) mismatches.push({address:format(address), range_hash_mismatch:true});
    }
    for (const [, addressText, wordText, instruction] of evidence.matchAll(/^([0-9a-f]{8})\t([0-9a-f]{8})\t(.+)$/gm)) {
        const address = Number.parseInt(addressText, 16), word = Number.parseInt(wordText, 16);
        if (read(address, 4).readUInt32BE() !== word) mismatches.push({address:format(address), instruction_word_mismatch:true});
        if (words.has(address) && words.get(address).word !== word) mismatches.push({address:format(address), conflicting_evidence:true});
        words.set(address, {word, instruction:instruction.trim()});
    }
}
if (!functions.length || !words.size) throw new Error('Empty disassembly evidence');
for (const [address, {word}] of words) {
    const opcode = word >>> 26;
    if (opcode !== 18 && opcode !== 16) continue;
    let displacement = opcode === 18 ? word & 0x03fffffc : word & 0xfffc;
    const sign = opcode === 18 ? 0x02000000 : 0x8000;
    if (displacement & sign) displacement -= sign * 2;
    const target = ((word & 2 ? 0 : address) + displacement) >>> 0;
    edges.push({from:format(address), target:format(target), link:Boolean(word & 1), conditional:opcode === 16});
}
const unresolved = [...words.entries()].filter(([,value]) => value.instruction === 'UNDECODED').map(([address,{word}]) => ({address:format(address),word:format(word)}));
const report = {schema_version:1, image_sha256:hash(image), image_base:format(base), functions, unique_words:words.size,
    decoded:words.size-unresolved.length, unresolved, mismatches, static_bytes_match:mismatches.length===0, direct_branch_edges:edges,
    scope:'Static byte/hash correspondence and encoded direct branches only; no execution, ABI or decompiler-semantic validation'};
writePrivateReport(outputPath, JSON.stringify(report,null,2)+'\n');
console.log(JSON.stringify({functions:functions.length,words:words.size,decoded:report.decoded,mismatches:mismatches.length}));
if (mismatches.length) process.exitCode = 1;
