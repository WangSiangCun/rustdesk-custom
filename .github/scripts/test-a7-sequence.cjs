'use strict';

const test = require('node:test');
const assert = require('node:assert/strict');
const { SourceSequence, checkLastSequence } = require('./a7-sequence.cjs');

test('source stops on the exact final sequence and never counts a further draw', () => {
  const source = new SourceSequence(4);
  assert.deepEqual(Array.from({ length: 6 }, () => source.next()), [0, 1, 2, 3, null, null]);
  assert.equal(source.lastSequence, 3);
  assert.equal(source.drawCalls, 4);
  const single = new SourceSequence(1);
  assert.equal(single.next(), 0);
  assert.equal(single.next(), null);
});

test('observed gaps and duplicates do not manufacture receiver FPS or excuse a missing final', () => {
  assert.deepEqual(checkLastSequence(9, [0, 3, 3, 9]), {
    valid: true, reason: 'final_sequence_matches', expected_final: 9, last_observed: 9,
    observations: 4, duplicate_observations: 1, skipped_between_observations: 7,
    receiver_fps: null, physical_present_fps: null,
  });
  assert.equal(checkLastSequence(9, [0, 8]).reason, 'final_sequence_missing');
  assert.equal(checkLastSequence(9, [0, 4, 3, 9]).reason, 'sequence_regression');
  assert.equal(checkLastSequence(9, [0, 10]).reason, 'out_of_range');
});

test('invalid bounds and absent observations are rejected explicitly', () => {
  for (const frames of [0, -1, 1.5, NaN, 1000001]) assert.throws(() => new SourceSequence(frames));
  assert.throws(() => checkLastSequence(9, []));
  assert.throws(() => checkLastSequence(-1, [0]));
});
