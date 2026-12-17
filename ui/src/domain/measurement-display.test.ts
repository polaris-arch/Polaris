import producerFixture from '@/contracts/measurement-producer.fixture.json';
import { describe, expect, it } from 'vitest';
import type { UserConfig, ServerConfig } from '@/contracts/types';
import { projectMeasurement, measurementText } from './measurement-display';
import { validMeasurementSnapshot } from './measurement-snapshot';
import { measurementFixture, measurementServer } from '@/store/measurement-fixture.test-support';

const server = { ...measurementServer('a'), subscriptionId: 'sub' };
const config = { servers: [server], subscriptions: [{ id: 'sub', name: 'Source' }] } as unknown as UserConfig;

describe('five-state, purpose-aware measurement projection', () => {
  it('distinguishes real success/failure, missing, expired, and planned pause', () => {
    const snapshot = measurementFixture(config, { a: 40 });
    expect(projectMeasurement(snapshot, server, 1500)).toMatchObject({ state: 'success', latency: 40 });
    expect(projectMeasurement(snapshot, server, 2001)).toMatchObject({ state: 'expired', latency: 40 });
    snapshot.rows = {}; expect(projectMeasurement(snapshot, server, 1500).state).toBe('unmeasured');
    snapshot.schedule = { state: 'paused', reason: 'metered', subscriptions: { sub: { periodMinutes: 30 } }, stalled: false };
    expect(projectMeasurement(snapshot, server, 1500).state).toBe('paused');
    snapshot.schedule.state = 'waiting'; snapshot.rows = measurementFixture(config, { a: null }).rows;
    expect(projectMeasurement(snapshot, server, 1500)).toMatchObject({ state: 'failed', latency: undefined });
  });
  it('keeps prefilter omission and disconnected measurement as different facts', () => {
    const snapshot = measurementFixture(config, { a: 40 });
    snapshot.rows.a.notIncluded = 'notInPool';
    expect(projectMeasurement(snapshot, server, 1500)).toMatchObject({ state: 'unmeasured', notIncluded: 'notInPool' });
    delete snapshot.rows.a.notIncluded;
    snapshot.rows.a.candidate!.disconnected = true; snapshot.rows.a.candidate!.identity.instance = { kind: 'temp' }; snapshot.rows.a.candidate!.identity.context = 'disconnected';
    expect(projectMeasurement(snapshot, server, 1500)).toMatchObject({ state: 'success', latency: 40, disconnected: true });
  });
  it('a newer system-purpose value never replaces the candidate value or its timestamp', () => {
    const snapshot = measurementFixture(config, { a: 40 });
    snapshot.rows.a.system = { ...snapshot.rows.a.candidate!, latency: 5,
      identity: { ...snapshot.rows.a.candidate!.identity, run: '2', path: 'system', origin: 'companion' } };
    expect(projectMeasurement(snapshot, server, 1500, 'candidate').latency).toBe(40);
    expect(projectMeasurement(snapshot, server, 1500, 'current')).toMatchObject({ latency: 5, purpose: 'system' });
    expect(measurementText(projectMeasurement(snapshot, server, 1500, 'current'), key => key)).toBe('5 ms');
  });
  it('backend identity exclusions cannot be made green by a recently received numeric value', () => {
    const snapshot = measurementFixture(config, { a: 1 });
    snapshot.rows.a.candidate!.state = 'expired';
    for (const reason of ['nodeChanged', 'instanceChanged', 'networkChanged', 'urlChanged', 'configurationChanged', 'connectionChanged', 'identityUnknown']) {
      snapshot.rows.a.candidate!.reason = reason;
      expect(projectMeasurement(snapshot, server, 1500)).toEqual({ state: 'unmeasured' });
      expect(projectMeasurement(snapshot, server, 1500, 'current')).toEqual({ state: 'unmeasured' });
    }
    for (const reason of ['expired', 'foregroundChanged']) {
      snapshot.rows.a.candidate!.reason = reason;
      expect(projectMeasurement(snapshot, server, 1500)).toMatchObject({ state: 'expired', latency: 1 });
      expect(measurementText(projectMeasurement(snapshot, server, 1500), key => key)).toBe('1 ms · measurement.expired');
    }
    expect(projectMeasurement(measurementFixture(config, { a: 1 }), server, 999)).toEqual({ state: 'unmeasured' });
    expect(projectMeasurement(snapshot, server, Number.NaN)).toEqual({ state: 'unmeasured' });
  });
  it('rejects malformed snapshots and path/identity mismatches', () => {
    const snapshot = measurementFixture(config, { a: 1 }); expect(validMeasurementSnapshot(snapshot)).toBe(true);
    snapshot.rows.a.candidate!.identity.path = 'system'; expect(validMeasurementSnapshot(snapshot)).toBe(false);
    const malformed = measurementFixture(config, { a: 1 }); malformed.rows.a.candidate!.latency = Number.NaN;
    expect(validMeasurementSnapshot(malformed)).toBe(false);
  });
});

describe('Rust producer display IPC interoperability', () => {
  it('accepts the actual stamped/readback golden and rejects the raw legacy event shape', () => {
    const snapshot = structuredClone(producerFixture.snapshot) as import('@/contracts/measurement-display').MeasurementSnapshot;
    expect(validMeasurementSnapshot(snapshot)).toBe(true);
    expect(projectMeasurement(snapshot as import('@/contracts/measurement-display').MeasurementSnapshot,
      producerFixture.server as ServerConfig, 1001)).toMatchObject({state:'success',latency:40});
    const raw = structuredClone(snapshot) as any;
    raw.rows.interop.candidate.identity.nodeFingerprint = producerFixture.legacyFingerprint;
    delete raw.rows.interop.candidate.identity.nodeFingerprintDigest;
    expect(validMeasurementSnapshot(raw)).toBe(false);
    const changed = structuredClone(snapshot);
    const candidate = changed.rows.interop.candidate;
    if (!candidate) throw new Error('Shared producer fixture is missing its candidate record');
    candidate.state = 'expired';
    candidate.reason = 'connectionChanged';
    expect(validMeasurementSnapshot(changed)).toBe(true);
    expect(projectMeasurement(changed as import('@/contracts/measurement-display').MeasurementSnapshot,
      producerFixture.server as ServerConfig,1001)).toEqual({state:'unmeasured'});
  });
});

it('native HTTP preserves source and timestamp, expires without extending on read, and owns pending candidates', () => {
  const snapshot = measurementFixture(config, { a: 40 });
  const app = snapshot.rows.a.candidate!;
  snapshot.rows.a.nativeHttp = { ...app, latency: 70, identity: { ...app.identity, path: 'nativeHttp', origin: 'nativeAuto', metric: 'native_http_v1', run: '1000' } };
  expect(validMeasurementSnapshot(snapshot)).toBe(true);
  expect(projectMeasurement(snapshot, server, 1500)).toMatchObject({ latency: 70, purpose: 'nativeHttp', measuredAt: 1000 });
  expect(projectMeasurement(snapshot, server, 2001)).toMatchObject({ state: 'expired', latency: 70, measuredAt: 1000 });
  snapshot.rows.a.nativeHttp.identity.metric = 'warm_ttfb_v1';
  expect(validMeasurementSnapshot(snapshot)).toBe(false);
  snapshot.rows.a.nativeHttp = null;
  expect(validMeasurementSnapshot(snapshot)).toBe(true);
  expect(projectMeasurement(snapshot, server, 1500)).toEqual({ state: 'unmeasured' });
  expect(projectMeasurement(snapshot, server, 1500, 'current')).toMatchObject({ state: 'success', latency: 40, purpose: 'candidate' });
  delete snapshot.rows.a.candidate;
  expect(projectMeasurement(snapshot, server, 1500, 'current')).toEqual({ state: 'unmeasured' });
  const malformed = structuredClone(snapshot) as any;
  malformed.rows.a.selected = null;
  expect(validMeasurementSnapshot(malformed)).toBe(false);
});

it('shows the original result with expiry, without routine source labels', () => {
  const snapshot = measurementFixture(config, { a: 40 });
  const record = snapshot.rows.a.candidate!;
  record.disconnected = true;
  record.identity.instance = { kind: 'temp' };
  record.identity.context = 'disconnected';
  expect(measurementText(projectMeasurement(snapshot, server, 1500), key => key)).toBe('40 ms');
  expect(measurementText(projectMeasurement(snapshot, server, 2001), key => key)).toBe('40 ms · measurement.expired');
  record.state = 'failed'; record.latency = null;
  record.failure = { phase: 'measure', kind: 'timeout' };
  expect(measurementText(projectMeasurement(snapshot, server, 1500), key => key)).toBe('nodes.timeout');
  expect(measurementText(projectMeasurement(snapshot, server, 2001), key => key)).toBe('nodes.timeout · measurement.expired');
  record.state = 'expired'; record.reason = 'expired';
  expect(measurementText(projectMeasurement(snapshot, server, 1500), key => key)).toBe('nodes.timeout · measurement.expired');
  record.failure.kind = 'transport';
  expect(measurementText(projectMeasurement(snapshot, server, 1500), key => key)).toBe('measurement.failed · measurement.expired');
});
