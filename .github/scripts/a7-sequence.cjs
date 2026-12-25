'use strict';

// Synthetic source only: no capture, network, device control or receiver inference.
class SourceSequence {
  constructor(frames) {
    if (!Number.isSafeInteger(frames) || frames < 1 || frames > 1000000) {
      throw new Error('frames must be an integer from 1 to 1000000');
    }
    this.frames = frames;
    this.drawCalls = 0;
    this.lastSequence = null;
  }

  next() {
    if (this.drawCalls === this.frames) return null;
    this.lastSequence = this.drawCalls++;
    return this.lastSequence;
  }
}

function checkLastSequence(expectedFinal, observed) {
  if (!Number.isSafeInteger(expectedFinal) || expectedFinal < 0 || expectedFinal >= 1000000) {
    throw new Error('expected final must be an integer from 0 to 999999');
  }
  if (!Array.isArray(observed) || observed.length === 0) {
    throw new Error('provide at least one manually observed sequence number');
  }
  let duplicates = 0;
  let skipped = 0;
  let previous = null;
  for (const sequence of observed) {
    if (!Number.isSafeInteger(sequence) || sequence < 0 || sequence > expectedFinal) {
      return { valid: false, reason: 'out_of_range', expected_final: expectedFinal };
    }
    if (previous !== null) {
      if (sequence < previous) {
        return { valid: false, reason: 'sequence_regression', expected_final: expectedFinal };
      }
      if (sequence === previous) duplicates++;
      skipped += Math.max(0, sequence - previous - 1);
    }
    previous = sequence;
  }
  return {
    valid: previous === expectedFinal,
    reason: previous === expectedFinal ? 'final_sequence_matches' : 'final_sequence_missing',
    expected_final: expectedFinal,
    last_observed: previous,
    observations: observed.length,
    duplicate_observations: duplicates,
    skipped_between_observations: skipped,
    receiver_fps: null,
    physical_present_fps: null,
  };
}

function mountSource(frames) {
  const canvas = document.getElementById('pattern');
  const context = canvas.getContext('2d');
  const status = document.getElementById('status');
  let active = null;
  let pending = null;
  let callbacks = 0;
  let startedAt = 0;

  function report(now, stopped) {
    const elapsed = Math.max(0, now - startedAt);
    status.textContent = JSON.stringify({
      state: stopped ? 'stopped_holding_last_sequence' : 'running',
      source_raf_callbacks: callbacks,
      source_draw_calls: active.drawCalls,
      source_last_sequence: active.lastSequence,
      expected_final_sequence: frames - 1,
      source_elapsed_ms: Math.round(elapsed),
      source_average_draw_calls_per_second: elapsed > 0 ? active.drawCalls * 1000 / elapsed : null,
      physical_paint_confirmed: false,
      receiver_fps: null,
      physical_present_fps: null,
    }, null, 2);
  }

  function tick(now) {
    pending = null;
    callbacks++;
    const sequence = active.next();
    if (sequence === null) return;
    context.fillStyle = sequence % 2 ? '#102a43' : '#f0f4f8';
    context.fillRect(0, 0, canvas.width, canvas.height);
    context.fillStyle = sequence % 2 ? '#ffffff' : '#102a43';
    context.font = 'bold 140px monospace';
    context.fillText(String(sequence).padStart(10, '0'), 40, 260);
    context.font = '30px monospace';
    context.fillText('A7 SOURCE sequence / final ' + (frames - 1), 40, 75);
    context.fillText('draw call only; not receiver FPS or physical paint', 40, 340);
    for (let bit = 0; bit < 20; bit++) {
      context.fillStyle = (sequence >>> bit) & 1 ? '#ffffff' : '#000000';
      context.fillRect(40 + bit * 60, 430, 50, 170);
    }
    const stopped = active.drawCalls === frames;
    if (stopped || callbacks % 30 === 0 || sequence === 0) report(now, stopped);
    if (!stopped) pending = requestAnimationFrame(tick);
  }

  document.getElementById('start').onclick = () => {
    if (pending !== null) cancelAnimationFrame(pending);
    active = new SourceSequence(frames);
    callbacks = 0;
    startedAt = performance.now();
    pending = requestAnimationFrame(tick);
  };
  document.getElementById('stop').onclick = () => {
    if (pending !== null) cancelAnimationFrame(pending);
    pending = null;
    if (active) report(performance.now(), true);
  };
}

if (typeof module !== 'undefined') {
  module.exports = { SourceSequence, checkLastSequence };
  if (require.main === module) {
    const fs = require('node:fs');
    const path = require('node:path');
    try {
      const [command, value, argument] = process.argv.slice(2);
      if (command === 'generate') {
        const frames = argument === undefined ? 600 : Number(argument);
        new SourceSequence(frames);
        if (!value) throw new Error('provide output HTML path');
        const source = SourceSequence.toString() + '\n' + mountSource.toString();
        const html = '<!doctype html><meta charset="utf-8"><title>A7 local source sequence</title>' +
          '<style>body{font:16px system-ui;background:#e5e7eb;color:#102a43;margin:20px}' +
          'canvas{width:min(100%,1280px);height:auto}button{padding:12px;margin:8px}pre{white-space:pre-wrap}</style>' +
          '<h1>A7 local source sequence</h1><p>Start explicitly. Local rAF schedules source draw calls, ' +
          'not confirmed paint, receiver FPS or GPU present. The final sequence stays visible. ' +
          'No screen capture, recording, network, or remote-session controls.</p>' +
          '<button id="start">Start / restart source</button><button id="stop">Stop and hold</button>' +
          '<pre id="status">Not started. Expected final sequence: ' + (frames - 1) + '</pre>' +
          '<canvas id="pattern" width="1280" height="720"></canvas>' +
          '<script>' + source + '\nmountSource(' + frames + ');</script>';
        fs.writeFileSync(value, html);
        process.stdout.write('A7_SOURCE_HTML=' + path.resolve(value) + '\nEXPECTED_FINAL_SEQUENCE=' + (frames - 1) + '\n');
      } else if (command === 'check') {
        if (argument === undefined || !/^\d+(,\d+)*$/.test(argument)) {
          throw new Error('usage: check EXPECTED_FINAL OBSERVED_COMMA_SEPARATED_INTEGERS');
        }
        const result = checkLastSequence(Number(value), argument.split(',').map(Number));
        process.stdout.write(JSON.stringify(result) + '\n');
        process.exitCode = result.valid ? 0 : 1;
      } else {
        throw new Error('usage: generate OUTPUT.html [FRAMES] | check EXPECTED_FINAL OBSERVED_CSV');
      }
    } catch (error) {
      process.stderr.write(error.message + '\n');
      process.exitCode = 2;
    }
  }
}
