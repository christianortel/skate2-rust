// SPDX-License-Identifier: MIT
// Bounded project-local REA bridge reuse. Never invokes stock REA admission/setup.
import fs from 'node:fs';
import path from 'node:path';
import crypto from 'node:crypto';
import {fileURLToPath} from 'node:url';
import {validatePrivateOutput, writePrivateReport} from './analysis-private-output.mjs';

const tools = path.dirname(fileURLToPath(import.meta.url));
const workspace = fs.realpathSync(path.resolve(tools, '..'));
const privateRoot = path.join(workspace, 'private');
export const SOURCE_COMMIT = '1770f38cfc6cbe87491d0de8b8730c305c5cf8ea';
export const SOURCE_PINS = Object.freeze({
    'bridge/ghidra/ReaGhidraBridge.java': 'f606560f25c3c28354c7447358817a67afcf29d869ef36210167e00272931d28',
    'bridge/ghidra/ReaGhidraExtensions.java': '23ed86c0f1c2144f8f0371398ba946883fa1607643b04c9eb02c883b3d4f4dfa',
    'LICENSE': '798f9e4d18e49b30bf2f12696c8ced73dc4e1413da375a333d01281543a1ea8b',
});
// Explicit batch resource budget: <=8 functions/8 windows, 16KiB selected bytes,
// 24 queries, 15s per decompile, 4096 reference edges and 16MiB serialized output.
export const LIMITS = Object.freeze({manifest_bytes:65536,functions:8,windows:8,function_bytes:4096,
    window_bytes:256,total_bytes:16384,queries:24,image_bytes:67108864,reference_edges:4096,
    decompile_seconds:15,output_bytes:16777216});
const METHODS = new Set(['read_bytes','read_function_instructions','analyze_function',
    'inspect_native_instruction','resolve_native_call_targets','xrefs']);
export const sha256 = value => crypto.createHash('sha256').update(value).digest('hex');
function exactKeys(value, keys, label) {
    if (!value || Array.isArray(value) || typeof value !== 'object' ||
        Object.keys(value).sort().join('|') !== [...keys].sort().join('|')) throw new Error(`Invalid ${label} keys`);
}
function integer(value, min, max, label) {
    if (!Number.isSafeInteger(value) || value < min || value > max) throw new Error(`Invalid ${label} limit`);
    return value;
}
function address(value) {
    if (typeof value !== 'string' || !/^0x[0-9a-f]{8}$/.test(value)) throw new Error('Use canonical lowercase 32-bit hex address');
    return Number.parseInt(value.slice(2),16);
}
function digest(value) {
    if (typeof value !== 'string' || !/^[0-9a-f]{64}$/.test(value)) throw new Error('Invalid SHA-256');
}
export function privateInput(value) {
    const resolved = path.resolve(value);
    const relative = path.relative(privateRoot, resolved);
    if (!relative || relative.startsWith('..') || path.isAbsolute(relative) ||
        relative.split(path.sep).some(p => /[\\/:]/.test(p) || /[. ]$/.test(p))) throw new Error('Input must stay inside workspace private directory');
    let current = workspace;
    for (const part of ['private', ...relative.split(path.sep)]) {
        current = path.join(current,part);
        if (fs.lstatSync(current).isSymbolicLink()) throw new Error('Private input must not redirect');
    }
    if (fs.realpathSync(resolved) !== resolved) throw new Error('Private input must not redirect');
    return resolved;
}
export function validateManifest(request, image) {
    exactKeys(request,['schema_version','image','functions','windows','queries'],'request');
    if (request.schema_version !== 1) throw new Error('Unsupported request schema');
    exactKeys(request.image,['path','sha256','mapped_base','bytes','language_id','compiler_spec'],'image');
    const profile = request.image;
    if (profile.language_id !== 'PowerPC:BE:64:64-32addr' || profile.compiler_spec !== 'default') throw new Error('Only attested big-endian PowerPC profile supported');
    digest(profile.sha256);
    const base = address(profile.mapped_base);
    integer(profile.bytes,4,LIMITS.image_bytes,'image bytes');
    if (base % 4 || profile.bytes % 4 || base + profile.bytes > 0x100000000) throw new Error('Invalid mapped range');
    if (!Buffer.isBuffer(image) || image.length !== profile.bytes || sha256(image) !== profile.sha256) throw new Error('Image identity mismatch');
    if (!Array.isArray(request.functions) || !Array.isArray(request.windows)) throw new Error('Scope arrays required');
    integer(request.functions.length,0,LIMITS.functions,'function count');
    integer(request.windows.length,0,LIMITS.windows,'window count');
    const ranges = [];
    for (const [kind,items,max] of [['function',request.functions,LIMITS.function_bytes],['window',request.windows,LIMITS.window_bytes]]) {
        for (const item of items) {
            exactKeys(item,['address','bytes','sha256'],kind);
            const start = address(item.address);
            integer(item.bytes,4,max,`${kind} bytes`); digest(item.sha256);
            if (start % 4 || item.bytes % 4 || start < base || start + item.bytes > base + profile.bytes) throw new Error('Scope outside mapped image or unaligned');
            if (sha256(image.subarray(start-base,start-base+item.bytes)) !== item.sha256) throw new Error('Scope byte identity mismatch');
            ranges.push({...item,kind,start,end:start+item.bytes});
        }
    }
    if (!ranges.length || ranges.reduce((n,r)=>n+r.bytes,0) > LIMITS.total_bytes) throw new Error('Selected byte budget exceeded or empty scope');
    const ordered = [...ranges].sort((a,b)=>a.start-b.start);
    if (ordered.some((r,i)=>i && r.start < ordered[i-1].end)) throw new Error('Overlapping scopes are ambiguous');
    if (!Array.isArray(request.queries)) throw new Error('Queries required');
    integer(request.queries.length,1,LIMITS.queries,'query count');
    for (const query of request.queries) {
        exactKeys(query,['method','params'],'query');
        if (!METHODS.has(query.method)) throw new Error('Only six read-only bounded REA methods allowed');
        const procedure = ['read_function_instructions','analyze_function'].includes(query.method);
        const keys = procedure ? query.method === 'analyze_function' ? ['procedure'] : ['document','procedure']
            : query.method === 'read_bytes' ? ['document','address','length'] : ['document','address'];
        exactKeys(query.params,keys,'query params');
        if ('document' in query.params && query.params.document !== null) throw new Error('Only current program document allowed');
        const start = address(query.params[procedure?'procedure':'address']);
        const length = query.method === 'read_bytes' ? integer(query.params.length,1,LIMITS.function_bytes,'read bytes') : 4;
        if (query.method !== 'read_bytes' && start % 4) throw new Error('PowerPC instruction/reference query must be word aligned');
        if (procedure ? !ranges.some(r=>r.kind==='function' && r.start===start) : !ranges.some(r=>start>=r.start && start+length<=r.end)) throw new Error('Query outside explicit scope');
    }
    return request;
}
export function verifySources(sourceRoot = path.join(tools,'rea-source')) {
    for (const [name,pin] of Object.entries(SOURCE_PINS)) {
        if (sha256(fs.readFileSync(path.join(sourceRoot,name))) !== pin) throw new Error(`Pinned REA source mismatch: ${name}`);
    }
}
function normalized(value) { return value.replace(/\r\n/g,'\n'); }
export function generateBridge(upstream, fragment) {
    const source = normalized(upstream);
    const start = source.indexOf('    @Override\n    public void run() throws Exception {');
    const end = source.indexOf('    private void serve(SessionDescriptor descriptor)',start);
    if (start < 0 || end < 0) throw new Error('Pinned REA entry anchors missing');
    const decompile = 'decompiler.decompileFunction(\n            function,\n            0,\n            monitor';
    if (source.split(decompile).length !== 2) throw new Error('Pinned REA decompile anchor changed');
    return (source.slice(0,start)+normalized(fragment).trimEnd()+'\n\n'+source.slice(end))
        .replace('public final class ReaGhidraBridge extends HeadlessScript','public final class ProjectPpcReaBridgeBatch extends HeadlessScript')
        .replace(decompile,decompile.replace('            0,','            15,'));
}
function snapshot(projectDirectory,projectName) {
    const result = {};
    const visit = input => {
        privateInput(input);
        const info = fs.lstatSync(input);
        if (info.isDirectory()) for(const name of fs.readdirSync(input).sort()) visit(path.join(input,name));
        else if (info.isFile()) result[path.relative(workspace,input).replaceAll(path.sep,'/')] = {bytes:info.size,sha256:sha256(fs.readFileSync(input))};
        else throw new Error('Unexpected project filesystem object');
    };
    visit(path.join(projectDirectory,projectName+'.gpr'));
    visit(path.join(projectDirectory,projectName+'.rep'));
    return result;
}
function write(directory,name,value) { writePrivateReport(path.join(directory,name),typeof value === 'string'?value:JSON.stringify(value,null,2)+'\n'); }
export function prepare(requestPath,outputDirectory,projectDirectory,projectName,programName) {
    const input = privateInput(requestPath);
    if (fs.statSync(input).size > LIMITS.manifest_bytes) throw new Error('Request exceeds 64KiB');
    const request = JSON.parse(fs.readFileSync(input,'utf8'));
    const imagePath = privateInput(request.image?.path);
    integer(request.image?.bytes,4,LIMITS.image_bytes,'image bytes');
    if (fs.statSync(imagePath).size !== request.image.bytes) throw new Error('Image size mismatch');
    const image = fs.readFileSync(imagePath);
    validateManifest(request,image);
    const project = privateInput(projectDirectory);
    for (const value of [projectName,programName]) if (typeof value !== 'string' || !value || /^[.-]/.test(value) || /[\\/:<>"|?*]/.test(value) || /[. ]$/.test(value)) throw new Error('Project/program name must be plain filename');
    const before = snapshot(project,projectName);
    verifySources();
    const output = validatePrivateOutput(outputDirectory,true);
    const bridge = generateBridge(fs.readFileSync(path.join(tools,'rea-source/bridge/ghidra/ReaGhidraBridge.java'),'utf8'),fs.readFileSync(path.join(tools,'ReaProjectBatch.run.java.fragment'),'utf8'));
    fs.mkdirSync(output);
    const normalizedRequest = {...request,image:{...request.image,path:imagePath}};
    const configuration = {output_directory:output,project_directory:project,project_name:projectName,program_name:programName,
        request_path:path.join(output,'request.json'),observation_path:path.join(output,'observations.json'),
        log_path:path.join(output,'ghidra.log'),script_log_path:path.join(output,'ghidra-script.log')};
    write(output,'request.json',normalizedRequest);
    write(output,'configuration.json',configuration);
    write(output,'ProjectPpcReaBridgeBatch.java',bridge);
    write(output,'ReaGhidraExtensions.java',fs.readFileSync(path.join(tools,'rea-source/bridge/ghidra/ReaGhidraExtensions.java'),'utf8'));
    write(output,'REA-MIT.txt',fs.readFileSync(path.join(tools,'rea-source/LICENSE'),'utf8'));
    write(output,'project-before.json',before);
    write(output,'provenance.json',{schema_version:1,upstream_url:'https://github.com/morluto/rea',upstream_commit:SOURCE_COMMIT,source_pins:SOURCE_PINS,
        generated_bridge_sha256:sha256(bridge),entry_fragment_sha256:sha256(fs.readFileSync(path.join(tools,'ReaProjectBatch.run.java.fragment'))),
        adapter_sha256:sha256(fs.readFileSync(fileURLToPath(import.meta.url))),limits:LIMITS,input_request:input,input_request_sha256:sha256(fs.readFileSync(input)),
        normalized_request_sha256:sha256(JSON.stringify(normalizedRequest,null,2)+'\n'),
        changes:['Rename class','Replace run entry with independently attested bounded project batch','Cap upstream decompile call at 15 seconds'],
        stock_cli_target_support:false,rea_session:false,title_execution:false,raw_prepared_flag_forged:false,
        database_policy:'-readOnly -noanalysis; temporary selected disassembly/function metadata discarded; compare all project file hashes'});
    return configuration;
}
export function verify(directory,providerExit) {
    const output = privateInput(directory);
    const config = JSON.parse(fs.readFileSync(path.join(output,'configuration.json'),'utf8'));
    const before = JSON.parse(fs.readFileSync(path.join(output,'project-before.json'),'utf8'));
    const after = snapshot(config.project_directory,config.project_name);
    write(output,'project-after.json',after);
    if (JSON.stringify(before)!==JSON.stringify(after)) throw new Error('Read-only project file hashes changed');
    if (Number(providerExit)!==0) throw new Error('Ghidra exited unsuccessfully; preserve this attempt');
    const provenance=JSON.parse(fs.readFileSync(path.join(output,'provenance.json'),'utf8'));
    if (sha256(fs.readFileSync(path.join(output,'request.json')))!==provenance.normalized_request_sha256) throw new Error('Normalized request changed');
    const request = JSON.parse(fs.readFileSync(path.join(output,'request.json'),'utf8'));
    const image = fs.readFileSync(privateInput(request.image.path)); validateManifest(request,image);
    const text = fs.readFileSync(path.join(output,'observations.json'),'utf8');
    if (Buffer.byteLength(text)>LIMITS.output_bytes) throw new Error('REA output size exceeded');
    const result = JSON.parse(text);
    if (!result.complete || result.target_executed!==false || result.rea_raw_preparation_flag_forged!==false || result.original_image_sha256!==request.image.sha256 || result.mapped_bytes_sha256!==request.image.sha256 ||
        result.mapped_start!==request.image.mapped_base || result.mapped_bytes!==request.image.bytes || result.language_id!==request.image.language_id || result.compiler_spec!==request.image.compiler_spec ||
        result.ghidra_version!=='12.1.4' || result.upstream_commit!==SOURCE_COMMIT || result.observations.length!==request.queries.length) throw new Error('Incomplete or mismatched REA attestation');
    const base = address(request.image.mapped_base);
    let checkedBytes=0,checkedInstructions=0;
    for(let i=0;i<request.queries.length;i++) {
        const query=request.queries[i], observation=result.observations[i];
        if (JSON.stringify(query)!==JSON.stringify({method:observation.method,params:observation.params})) throw new Error('REA query identity mismatch');
        if(query.method==='read_bytes') {
            const bytes=image.subarray(address(query.params.address)-base,address(query.params.address)-base+query.params.length);
            if(!observation.result.complete || observation.result.returned_bytes!==bytes.length || observation.result.bytes_hex!==bytes.toString('hex')) throw new Error('REA bytes differ from source image');
            checkedBytes+=bytes.length;
        }
        if(query.method==='inspect_native_instruction' && observation.result.status==='decoded') {
            const r=observation.result,start=address(query.params.address)-base;
            if(r.length!==4 || r.bytes!==image.subarray(start,start+4).toString('hex')) throw new Error('REA instruction bytes differ from image');
            checkedInstructions++;
        }
        if(['read_function_instructions','analyze_function'].includes(query.method)) {
            const f=request.functions.find(f=>f.address===query.params.procedure), value=observation.result.value;
            const lines=query.method==='analyze_function'?value.assembly:value.instructions;
            if(value.procedure.body.total_bytes!==f.bytes || value.procedure.body.non_contiguous || lines.length!==f.bytes/4 || lines.some((line,j)=>!line.startsWith('0x'+(address(f.address)+4*j).toString(16)+': '))) throw new Error('REA function extent/decoded coverage mismatch');
            checkedInstructions+=lines.length;
        }
    }
    const log=fs.readFileSync(config.log_path,'utf8');
    if(!log.includes('Processing read-only project file') || !log.includes('Discarding changes to')) throw new Error('Read-only discard log missing');
    verifySources();
    if(sha256(fs.readFileSync(path.join(output,'ProjectPpcReaBridgeBatch.java')))!==provenance.generated_bridge_sha256) throw new Error('Generated bridge changed');
    const verification={schema_version:1,passed:true,project_files_unchanged:Object.keys(after).length,observations:result.observations.length,
        source_image_bytes_compared:checkedBytes,instruction_positions_checked:checkedInstructions,scope:'Static REA observations only; no original-source, game execution or ABI proof'};
    write(output,'verification.json',verification);
    const files={};
    for(const name of fs.readdirSync(output).sort()) {
        const file=path.join(output,name); if(!fs.lstatSync(file).isFile()) throw new Error('Unexpected output directory content');
        files[name]={bytes:fs.statSync(file).size,sha256:sha256(fs.readFileSync(file))};
    }
    write(output,'freeze.json',{schema_version:1,verification,files});
    return verification;
}
if (process.argv[1] && path.resolve(process.argv[1])===fileURLToPath(import.meta.url)) {
    const [mode,...args]=process.argv.slice(2);
    try {
        if(mode==='prepare' && args.length===5) console.log(JSON.stringify(prepare(...args)));
        else if(mode==='verify' && args.length===2) console.log(JSON.stringify(verify(...args)));
        else throw new Error('Usage: analysis-rea-project.mjs prepare request output-directory project-directory project-name program-name | verify output-directory provider-exit');
    } catch(error) { console.error(error.message); process.exitCode=1; }
}
