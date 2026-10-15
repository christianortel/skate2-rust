// SPDX-License-Identifier: MIT
import fs from 'node:fs';
import crypto from 'node:crypto';
import assert from 'node:assert/strict';
import {compareSnapshotRecords} from './cpu-slice-snapshots.mjs';
import {validatePrivateOutput, writePrivateReport} from './analysis-private-output.mjs';

const [actualPath, referencePath, output] = process.argv.slice(2);
if (!actualPath || !referencePath || !output) throw new Error('usage: node tools/compare-cpu-slice.mjs ACTUAL REFERENCE private/new-report.json');
validatePrivateOutput(output);
const hash = bytes => crypto.createHash('sha256').update(bytes).digest('hex');
const actual = fs.readFileSync(actualPath), reference = fs.readFileSync(referencePath);
assert.equal(hash(reference), '6c0cc8ad8084e9aeed15a2d3650c8d3be1d7c8348ea38249755360f928a2a3a7', 'Unknown legacy reference; refusing status exclusions');
assert.equal(reference.length, 16150336);
const result = compareSnapshotRecords(actual, reference);
const evidence = {schema_version:1, matched:true,
    scope:'848 bounded original-function cases; all state bytes compared except 64 FPSCR fields checked independently against exact input-derived PowerPC result classifications',
    full_snapshot_hash_match:false, original_console_fidelity:false, ...result,
    status_basis:'PowerPC User Instruction Set Architecture v2.02 Book I, floating status/result-classification and FADDS rules. Exact finite quarter-unit sums clear FR/FI, set FPRF, and raise no exception.',
    source:'https://powerpc.dev/general/PPC_Vers202_Book1_public.pdf',
    inputs:[{path:actualPath,sha256:hash(actual)},{path:referencePath,sha256:hash(reference)}],
    comparator_sources:['compare-cpu-slice.mjs','cpu-slice-snapshots.mjs'].map(name=>({path:`tools/${name}`,sha256:hash(fs.readFileSync(new URL(name, import.meta.url)))}))};
writePrivateReport(output, JSON.stringify(evidence, null, 2) + '\n');
console.log(JSON.stringify({matched:true,...result,output}));
