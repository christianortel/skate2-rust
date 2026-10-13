// SPDX-License-Identifier: MIT
// Compare a direct image with a historical mapped image without copying bytes into reports.
import fs from 'node:fs';
import crypto from 'node:crypto';
import {validatePrivateOutput, writePrivateReport} from './analysis-private-output.mjs';
const [directPath,referencePath,outputPath,referenceImportLog] = process.argv.slice(2);
if (!outputPath) throw new Error('Usage: node analysis-image-diff.mjs direct.bin reference.bin private/report.json [reference-import-log.txt]');
validatePrivateOutput(outputPath);
const direct=fs.readFileSync(directPath), reference=fs.readFileSync(referencePath);
if(direct.length!==reference.length) throw new Error('Image sizes differ; section comparison requires equal mapped extents');
if(direct.subarray(0,2).toString()!=='MZ') throw new Error('Direct image lacks MZ header');
const pe=direct.readUInt32LE(0x3c);
if(direct.subarray(pe,pe+4).toString('hex')!=='50450000') throw new Error('Direct image lacks PE signature');
const count=direct.readUInt16LE(pe+6),optSize=direct.readUInt16LE(pe+20);
const base=direct.readUInt32LE(pe+24+28),table=pe+24+optSize;
if(count>96 || table+count*40>direct.length) throw new Error('Invalid PE section extent');
const digest=b=>crypto.createHash('sha256').update(b).digest('hex');
const differences=(start,size)=>{
 if(start<0 || size<0 || start+size>direct.length) throw new Error('Invalid mapped extent');
 let changed=0,runStart=null,ranges=[];
 for(let i=start;i<start+size;i++){
  if(direct[i]!==reference[i]){changed++;if(runStart===null)runStart=i;}
  else if(runStart!==null){ranges.push({guest_start:'0x'+(base+runStart).toString(16),bytes:i-runStart});runStart=null;}
 }
 if(runStart!==null)ranges.push({guest_start:'0x'+(base+runStart).toString(16),bytes:start+size-runStart});
 return {changed_bytes:changed,changed_ranges:ranges.length,first_ranges:ranges.slice(0,32)};
};
const sections=[];
for(let i=0;i<count;i++){
 const s=table+i*40,name=direct.subarray(s,s+8).toString('ascii').replace(/\0.*$/,''),size=direct.readUInt32LE(s+8),rva=direct.readUInt32LE(s+12);
 const mapped=Math.min(size,Math.max(0,direct.length-rva));
 sections.push({name,guest_start:'0x'+(base+rva).toString(16),virtual_bytes:size,mapped_bytes:mapped,
   direct_sha256:digest(direct.subarray(rva,rva+mapped)),reference_sha256:digest(reference.subarray(rva,rva+mapped)),...differences(rva,mapped)});
}
const result={schema_version:1,direct_sha256:digest(direct),historical_reference_sha256:digest(reference),image_bytes:direct.length,
 image_base:'0x'+base.toString(16),...differences(0,direct.length),sections,
 scope:'Byte differences only; an import-fixup explanation requires matching the changed addresses to loader/import evidence.'};
if(referenceImportLog){
 const log=fs.readFileSync(referenceImportLog,'utf8');
 const imports=[...log.matchAll(/^import=(\S+) ordinal=(\d+) value=([0-9A-Fa-f]+) thunk=([0-9A-Fa-f]+)/gm)].map(([,library,ordinal,value,thunk])=>({library,ordinal:Number(ordinal),value_address:Number.parseInt(value,16),thunk_address:Number.parseInt(thunk,16)}));
 const changedImports=new Map();let unexplained=0;
 for(let i=0;i<direct.length;i++)if(direct[i]!==reference[i]){
   const found=imports.find(entry=>base+i>=entry.value_address&&base+i<entry.value_address+4);
   if(found)changedImports.set(found.value_address,found);else unexplained++;
 }
 result.import_comparison={recorded_imports:imports.length,changed_import_values:[...changedImports.values()],unexplained_changed_bytes:unexplained,all_changes_within_recorded_import_values:unexplained===0};
 result.scope='Changed bytes are compared with the historical loader import-value addresses; no import service implementation is implied.';
}
writePrivateReport(outputPath,JSON.stringify(result,null,2)+'\n');
console.log(JSON.stringify({image_bytes:result.image_bytes,changed_bytes:result.changed_bytes,changed_ranges:result.changed_ranges,sections:sections.map(s=>({name:s.name,changed_bytes:s.changed_bytes}))}));
