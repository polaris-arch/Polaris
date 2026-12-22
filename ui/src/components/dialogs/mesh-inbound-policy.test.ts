import { describe, expect, it } from 'vitest';
import type { MeshInboundPolicy } from '@/contracts/types';
import {
  applyMeshInboundPolicy,
  meshInboundPolicyError,
  normalizeMeshInboundPolicy,
} from './MeshInboundPolicyEditor';

const grant = (overrides: Record<string, unknown> = {}): MeshInboundPolicy => ({
  mode: 'allowlist',
  rules: [{
    sourceCidrs: ['10.8.0.2/32'],
    network: 'tcp',
    ports: ['8080'],
    target: 'local',
    ...overrides,
  }],
});

describe('mesh inbound policy editor boundary', () => {
  it('keeps legacy absent and round trips explicit modes', () => {
    const server = { id: 'ts', name: 'TS', protocol: 'tailscale' as const, address: '', port: 0 };
    expect(normalizeMeshInboundPolicy(undefined)).toBeUndefined();
    applyMeshInboundPolicy(server, { mode: 'block' });
    expect(server).toHaveProperty('meshInboundPolicy', { mode: 'block' });
    applyMeshInboundPolicy(server, undefined);
    expect(server).not.toHaveProperty('meshInboundPolicy');
  });

  it('validates explicit destinations in default services mode', () => {
    const normalized = normalizeMeshInboundPolicy({
      mode: 'services', forward: true, targetCidrs: [' 192.168.1.23/32 ', 'fd12:3456::23/128'],
    });
    expect(normalized).toEqual({ mode: 'services', forward: true, targetCidrs: ['192.168.1.23/32', 'fd12:3456::23/128'] });
    for (const protocol of ['wireguard', 'openconnect', 'openvpn-client', 'masque-client'] as const) {
      expect(meshInboundPolicyError(normalized, protocol)).toBeNull();
    }
    expect(meshInboundPolicyError(normalized, 'tailscale')).toBe('meshInbound.unsupported');
    expect(meshInboundPolicyError(normalized, 'ikev2-client')).toBe('meshInbound.unsupported');
    for (const targetCidrs of [[], ['192.0.2.1'], ['192.0.2.1/0'], ['::/0'], ['127.0.0.1/32'], ['::1/128'], ['::ffff:127.0.0.1/128']]) {
      expect(meshInboundPolicyError({ mode: 'services', forward: true, targetCidrs }, 'wireguard'))
        .toBe('meshInbound.lanForwardInvalid');
    }
  });

  it('omits the default when off and retains only valid destinations from an edited draft', () => {
    expect(normalizeMeshInboundPolicy({ mode: 'services', forward: false, targetCidrs: [] })).toBeUndefined();
    const targetCidrs = ['192.168.1.0/24', 'invalid', ' ', 'fd12::/64', '::/0'];
    expect(normalizeMeshInboundPolicy({ mode: 'services', forward: false, targetCidrs })).toEqual({
      mode: 'services', forward: false, targetCidrs: ['192.168.1.0/24', 'fd12::/64'],
    });
  });

  it('requires source, port, and WG host prefixes for an allowlist', () => {
    expect(meshInboundPolicyError(grant({ sourceCidrs: [] }), 'tailscale')).toBe('meshInbound.sourceInvalid');
    expect(meshInboundPolicyError(grant({ ports: [] }), 'tailscale')).toBe('meshInbound.portInvalid');
    expect(meshInboundPolicyError(grant(), 'wireguard', ['10.8.0.1/24'])).toBe('meshInbound.wgHostPrefix');
    expect(meshInboundPolicyError(grant(), 'wireguard', ['10.8.0.1/32'])).toBeNull();
    expect(meshInboundPolicyError({ mode: 'block' }, 'wireguard', [])).toBeNull();
  });

  it('preserves existing IKEv2 subnet restrictions and explicit blocking', () => {
    const legacy = grant({ target: 'forward', targetCidrs: ['10.90.0.0/24'] });
    expect(normalizeMeshInboundPolicy(legacy)).toEqual(legacy);
    expect(meshInboundPolicyError(legacy, 'ikev2-client')).toBeNull();
    expect(meshInboundPolicyError(grant(), 'ikev2-client')).toBeNull();
    expect(meshInboundPolicyError({ mode: 'block' }, 'ikev2-client')).toBeNull();
  });

  it('allows port 53 and the full range without treating local aliases as subnet targets', () => {
    for (const network of ['udp', 'both'] as const) {
      for (const port of ['53', '50-60', '1-65535']) {
        expect(meshInboundPolicyError(grant({ network, ports: [port] }), 'tailscale')).toBeNull();
      }
    }
    for (const cidr of ['127.0.0.1/32', '0.0.0.0/32', '0:0:0:0:0:0:0:1/128',
      '::ffff:127.0.0.1/128', '::ffff:0.0.0.0/128']) {
      expect(meshInboundPolicyError(grant({ target: 'forward', targetCidrs: [cidr] }), 'tailscale'))
        .toBe('meshInbound.targetInvalid');
    }
    const anySubnet = grant({ target: 'forward', targetCidrs: ['0.0.0.0/0'] });
    expect(meshInboundPolicyError(anySubnet, 'tailscale')).toBeNull();
    expect(meshInboundPolicyError(anySubnet, 'masque-client')).toBe('meshInbound.lanForwardInvalid');
  });
});
