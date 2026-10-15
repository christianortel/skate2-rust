// SPDX-License-Identifier: MIT
import test from 'node:test';
import assert from 'node:assert/strict';
import {compareSnapshotRecords} from './cpu-slice-snapshots.mjs';

function fixture() {
    const records = [], modified = [], offsets = [];
    let offset = 0;
    for (const [category, count] of [512,64,16,128,128].entries()) {
        for (let index = 0; index < count; index++) {
            const record = Buffer.alloc(2596 + 3 * (8 + 16) + 8);
            record.writeUInt32BE(category); record.writeUInt32BE(index,4);
            for (let region=0; region<3; region++) {
                record.writeUInt32BE(0x1000 + region * 16,2596 + region * 24);
                record.writeUInt32BE(16,2600 + region * 24);
            }
            record.writeUInt32BE(1,record.length-8);
            record.writeUInt32BE(0x1000,record.length-4);
            const current = Buffer.from(record);
            if (category===1) {
                const quarters=index-32+2*(index%9-4);
                current.writeUInt32BE((quarters<0?8:quarters>0?4:2)<<12,544);
            }
            offsets.push(offset); offset += record.length;
            records.push(record); modified.push(current);
        }
    }
    return {reference:Buffer.concat(records),actual:Buffer.concat(modified),offsets};
}

test('accepts only the expected exact-result classifications across all records',()=>{
    const {actual,reference}=fixture();
    const result=compareSnapshotRecords(actual,reference);
    assert.equal(result.records,848); assert.equal(result.architecture_checked_fpscr_fields,64);
    assert.deepEqual(result.classifications,{negative_normal:33,positive_normal:31,positive_zero:0});
});
test('rejects old zero FPSCR and unexpected sticky/rounding flags',()=>{
    for (const status of [0,0x80004000,0x44000,0x24000,0x4001]) {
        const {actual,reference,offsets}=fixture();
        actual.writeUInt32BE(status,offsets[512]+544);
        assert.throws(()=>compareSnapshotRecords(actual,reference),/Wrong FPSCR/);
    }
});
test('does not exclude GPR, FPR, vector, memory or call changes in floating cases',()=>{
    for (const position of [8,264,548,2604,2672]) {
        const {actual,reference,offsets}=fixture();
        actual[offsets[512]+position]^=1;
        assert.throws(()=>compareSnapshotRecords(actual,reference));
    }
});
test('does not exclude FPSCR changes in other categories',()=>{
    const {actual,reference}=fixture(); actual[544]=1;
    assert.throws(()=>compareSnapshotRecords(actual,reference),/State mismatch/);
});
test('rejects changed legacy status, reordered cases and malformed records',()=>{
    const {actual,reference,offsets}=fixture();
    const changed=Buffer.from(reference); changed[offsets[512]+544]=1;
    assert.throws(()=>compareSnapshotRecords(actual,changed),/Legacy FPSCR/);
    const reordered=Buffer.from(actual); reordered.writeUInt32BE(1,4);
    assert.throws(()=>compareSnapshotRecords(reordered,reference),/record order/);
    const malformed=Buffer.from(actual); malformed.writeUInt32BE(0xffffffff,2600);
    assert.throws(()=>compareSnapshotRecords(malformed,reference),/Truncated/);
});
test('rejects truncation and trailing bytes instead of comparing a prefix',()=>{
    const {actual,reference}=fixture();
    assert.throws(()=>compareSnapshotRecords(actual.subarray(0,-1),reference.subarray(0,-1)),/Truncated/);
    assert.throws(()=>compareSnapshotRecords(Buffer.concat([actual,Buffer.alloc(1)]),Buffer.concat([reference,Buffer.alloc(1)])),/trailing/);
});
