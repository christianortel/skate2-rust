// SPDX-License-Identifier: MIT
// Check bounded Ghidra output against the extracted image and AOT byte annotations.
import fs from 'node:fs';
import crypto from 'node:crypto';
import {validatePrivateOutput, writePrivateReport} from './analysis-private-output.mjs';
const [imagePath, evidencePath, generatedPath, outputPath] = process.argv.slice(2);
if (!outputPath) throw new Error('Usage: node analysis-verify.mjs image.bin ghidra.txt generated.rs output.json');
validatePrivateOutput(outputPath);
const image = fs.readFileSync(imagePath);
const evidence = fs.readFileSync(evidencePath, 'utf8');
const generated = fs.readFileSync(generatedPath, 'utf8');
const base = 0x82000000;
const sourceWords = new Map([...generated.matchAll(/\/\/ ([0-9a-f]{8}): ([0-9a-f]{8})/g)].map(m => [m[1], m[2]]));
const lines = [...evidence.matchAll(/^([0-9a-f]{8})\t([0-9a-f]{8})\t(.+)$/gm)];
const mismatches = [];
for (const [, address, word] of lines) {
    const offset = Number.parseInt(address, 16) - base;
    const actual = image.subarray(offset, offset + 4).toString('hex');
    if (actual !== word || sourceWords.get(address) !== word) mismatches.push({address, actual, ghidra: word, aot: sourceWords.get(address)});
}
const functions = [...evidence.matchAll(/^function=([0-9a-f]{8}) bytes=(\d+) sha256=([0-9a-f]{64})$/gm)].map(([,address,length,sha256]) => {
    const offset = Number.parseInt(address, 16) - base;
    const computed = crypto.createHash('sha256').update(image.subarray(offset, offset + Number(length))).digest('hex');
    if (sha256 !== computed) mismatches.push({address, ghidra_sha256: sha256, computed});
    return {address:'0x'+address,bytes:Number(length),sha256,hash_matches:sha256===computed};
});
if (lines.length !== sourceWords.size || lines.length === 0 || functions.length === 0) mismatches.push({coverage:'Ghidra/AOT instruction count mismatch or empty evidence',ghidra:lines.length,aot:sourceWords.size});
const result = {
    schema_version:1,
    image_sha256:crypto.createHash('sha256').update(image).digest('hex'),
    expected_source_xex_sha256:'116ba3ee37fcf0d8db60b7d47c971fdb6d3eb2a7a4d3cfc3611a06704a588ae5',
    mapped_base:'0x82000000',
    language:'PowerPC:BE:64:64-32addr',
    functions,
    instructions_checked:lines.length,
    decoded:lines.filter(m=>m[3].trim()!=='UNDECODED').length,
    undecoded:lines.filter(m=>m[3].trim()==='UNDECODED').map(m=>({address:'0x'+m[1],word:m[2]})),
    mismatches,
    byte_mapping_matches:mismatches.length===0,
    scope:'static byte identity/disassembly only; no hardware execution or generic VMX128 support established'
};
writePrivateReport(outputPath,JSON.stringify(result,null,2)+'\n');
console.log(JSON.stringify({instructions_checked:result.instructions_checked,decoded:result.decoded,undecoded:result.undecoded.length,mismatches:mismatches.length}));
if(mismatches.length)process.exitCode=1;
