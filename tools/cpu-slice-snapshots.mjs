// SPDX-License-Identifier: MIT
// The legacy C++ oracle omitted FADDS status. Only its 64 FPSCR fields differ
// from the current contract; validate those from the exact quarter-unit inputs.
import assert from 'node:assert/strict';

const cases = [512, 64, 16, 128, 128];
const fpscrOffset = 8 + 32 * 8 + 32 * 8 + 8 + 8 + 4 + 4;
const fixedBytes = fpscrOffset + 4 + 128 * 16;

function endOfRecord(bytes, start, category, index) {
    assert(start + fixedBytes <= bytes.length, 'Truncated CPU snapshot');
    assert.equal(bytes.readUInt32BE(start), category, 'Wrong category or record order');
    assert.equal(bytes.readUInt32BE(start + 4), index, 'Wrong case or record order');
    let end = start + fixedBytes;
    for (let region = 0; region < 3; region++) {
        assert(end + 8 <= bytes.length, 'Truncated memory header');
        const length = bytes.readUInt32BE(end + 4);
        end += 8 + length;
        assert(end <= bytes.length, 'Truncated memory data');
    }
    assert(end + 4 <= bytes.length, 'Truncated call count');
    end += 4 + bytes.readUInt32BE(end) * 4;
    assert(end <= bytes.length, 'Truncated call trace');
    return end;
}

export function compareSnapshotRecords(actual, reference) {
    assert.equal(actual.length, reference.length, 'Snapshot length mismatch');
    let start = 0;
    let records = 0;
    const classifications = {negative_normal:0, positive_normal:0, positive_zero:0};
    for (let category = 0; category < cases.length; category++) {
        for (let index = 0; index < cases[category]; index++) {
            const end = endOfRecord(reference, start, category, index);
            assert.equal(endOfRecord(actual, start, category, index), end, 'Record extent mismatch');
            const status = start + fpscrOffset;
            if (category === 1) {
                // a=(index-32)/4; b=(index%9-4)/2. Exact cancellation under
                // round-to-nearest gives +0. FPRF encodings: -normal=8,+normal=4,+0=2.
                const quarters = index - 32 + 2 * (index % 9 - 4);
                const classification = quarters < 0 ? 8 : quarters > 0 ? 4 : 2;
                classifications[quarters < 0 ? 'negative_normal' : quarters > 0 ? 'positive_normal' : 'positive_zero']++;
                assert.equal(reference.readUInt32BE(status), 0, 'Legacy FPSCR assumption changed');
                assert.equal(actual.readUInt32BE(status), classification << 12, `Wrong FPSCR for floating case ${index}`);
                assert(actual.subarray(start, status).equals(reference.subarray(start, status)), `State mismatch before FPSCR in floating case ${index}`);
                assert(actual.subarray(status + 4, end).equals(reference.subarray(status + 4, end)), `State mismatch after FPSCR in floating case ${index}`);
            } else {
                assert(actual.subarray(start, end).equals(reference.subarray(start, end)), `State mismatch in category ${category}, case ${index}`);
            }
            start = end;
            records++;
        }
    }
    assert.equal(start, reference.length, 'Unexpected trailing records or bytes');
    return {records, total_bytes:actual.length, legacy_compared_bytes:actual.length - 64 * 4,
        architecture_checked_fpscr_fields:64, classifications};
}
