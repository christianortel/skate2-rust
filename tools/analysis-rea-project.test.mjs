// SPDX-License-Identifier: MIT
import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import {fileURLToPath} from 'node:url';
import {validateManifest,sha256,verifySources,generateBridge,prepare} from './analysis-rea-project.mjs';

const tools=path.dirname(fileURLToPath(import.meta.url));
const image=Buffer.alloc(64,0);
const request=()=>({schema_version:1,image:{path:'private/fixture.bin',sha256:sha256(image),mapped_base:'0x10000000',bytes:64,
    language_id:'PowerPC:BE:64:64-32addr',compiler_spec:'default'},
    functions:[{address:'0x10000000',bytes:16,sha256:sha256(image.subarray(0,16))}],
    windows:[{address:'0x10000020',bytes:16,sha256:sha256(image.subarray(32,48))}],
    queries:[{method:'read_bytes',params:{document:null,address:'0x10000020',length:16}}]});

test('admits explicit real-byte scopes and six read-only query types',()=>{
    const input=request();
    input.queries.push({method:'read_function_instructions',params:{document:null,procedure:'0x10000000'}},
        {method:'analyze_function',params:{procedure:'0x10000000'}},
        ...['inspect_native_instruction','resolve_native_call_targets','xrefs'].map(method=>({method,params:{document:null,address:'0x10000020'}})));
    assert.equal(validateManifest(input,image),input);
});
test('rejects metadata writes, unknown params, whole-function claims on windows and out-of-scope reads',()=>{
    for(const change of [r=>r.queries[0].method='annotate_native_function',r=>r.queries[0].params.extra=true,
        r=>r.queries[0]={method:'analyze_function',params:{procedure:'0x10000020'}},
        r=>r.queries[0].params.length=20,r=>r.queries[0].params.document='other',
        r=>r.queries[0]={method:'xrefs',params:{document:null,address:'0x10000021'}}]) {
        const input=request();change(input);assert.throws(()=>validateManifest(input,image));
    }
});
test('rejects false byte identities, architecture, overlap and resource overflow',()=>{
    for(const change of [r=>r.image.sha256='0'.repeat(64),r=>r.functions[0].sha256='0'.repeat(64),
        r=>r.image.language_id='x86:LE:32:default',r=>r.windows[0].address='0x10000000',
        r=>r.queries=Array.from({length:25},()=>r.queries[0]),r=>r.windows[0].bytes=260,
        r=>r.functions[0].bytes=4097,r=>r.functions[0].address='0x10000001']) {
        const input=request();change(input);assert.throws(()=>validateManifest(input,image));
    }
});
test('pinned upstream bytes are mandatory and generation changes only entry, class and timeout',()=>{
    verifySources();
    const upstream=fs.readFileSync(path.join(tools,'rea-source/bridge/ghidra/ReaGhidraBridge.java'),'utf8').replaceAll('\r\n','\n');
    const fragment=fs.readFileSync(path.join(tools,'ReaProjectBatch.run.java.fragment'),'utf8');
    const generated=generateBridge(upstream,fragment);
    const runStart=upstream.indexOf('    @Override\n    public void run() throws Exception {');
    const serveStart=upstream.indexOf('    private void serve(SessionDescriptor descriptor)',runStart);
    const restored=generated.slice(0,generated.indexOf('    // SPDX-License-Identifier: MIT (workspace-authored entry fragment).'))+
        upstream.slice(runStart,serveStart)+generated.slice(generated.indexOf('    private void serve(SessionDescriptor descriptor)'));
    assert.equal(restored.replace('class ProjectPpcReaBridgeBatch extends','class ReaGhidraBridge extends')
        .replace('decompiler.decompileFunction(\n            function,\n            15,','decompiler.decompileFunction(\n            function,\n            0,'),upstream);
    const fixture=fs.mkdtempSync(path.join(os.tmpdir(),'rea-source-pin-test-'));
    try {fs.mkdirSync(path.join(fixture,'bridge/ghidra'),{recursive:true});fs.writeFileSync(path.join(fixture,'bridge/ghidra/ReaGhidraBridge.java'),'tampered');assert.throws(()=>verifySources(fixture),/source mismatch/);}
    finally {
        const resolved=fs.realpathSync(fixture);
        assert.equal(resolved,path.resolve(fixture));
        assert.ok(resolved.startsWith(fs.realpathSync(os.tmpdir())+path.sep));
        assert.ok(path.basename(resolved).startsWith('rea-source-pin-test-'));
        fs.rmSync(resolved,{recursive:true});
    }
});
test('preparation rejects public request paths before writing output',()=>{
    assert.throws(()=>prepare(path.join(tools,'analysis-pins.json'),'private/unused-test-output','private/missing','test','test'),/inside workspace private/);
});
test('preparation rejects existing and public output paths',()=>{
    const privateRoot=fs.realpathSync(path.join(tools,'../private'));
    const fixture=fs.mkdtempSync(path.join(privateRoot,'rea-adapter-output-test-'));
    try {
        const input=request();input.image.path=path.join(fixture,'image.bin');
        fs.writeFileSync(input.image.path,image);
        fs.writeFileSync(path.join(fixture,'request.json'),JSON.stringify(input));
        fs.writeFileSync(path.join(fixture,'project.gpr'),'');
        fs.mkdirSync(path.join(fixture,'project.rep'));
        fs.mkdirSync(path.join(fixture,'existing-output'));
        const invoke=output=>prepare(path.join(fixture,'request.json'),output,fixture,'project','program.bin');
        assert.throws(()=>invoke(path.join(fixture,'existing-output')),/overwrite/);
        assert.throws(()=>invoke(path.join(tools,'not-private-output')),/inside this workspace private/);
        assert.deepEqual(fs.readdirSync(path.join(fixture,'existing-output')),[]);
    } finally {
        const resolved=fs.realpathSync(fixture);
        assert.equal(resolved,path.resolve(fixture));
        assert.ok(resolved.startsWith(privateRoot+path.sep));
        assert.ok(path.basename(resolved).startsWith('rea-adapter-output-test-'));
        fs.rmSync(resolved,{recursive:true});
    }
});
