/**
 * ListEditor 批量导入 —— 守「控件名不副实」这个缺陷的根因。
 *
 * 旧实现是 `onChange([...value,'','',''])`：按钮叫「批量导入」，做的却是追加三个空框，
 * 没有任何粘贴/拆分/去重。本门断言的是**导入语义真的存在**（拆分 + 去重 + 上限），
 * 一旦有人把实现退回「追加空行」，这里的每一条都会红。
 */
import { describe, it, expect } from 'vitest';
import { parseBulkEntries } from './ListEditor';
import {
  bypassEntryIdentity, dnsSuffixIdentity, importListEntryRows, inboundExcludeIdentity, isValidBypassEntry,
  isValidInboundExcludeEntry, isValidListDomain, isValidMobileBypassEntry, listEntryRows, listEntrySources,
} from '@/domain/list-entries';
import { dnsUpstreamIdentity, editNodeResolverInventory } from './settings-dns-logic';

it('keeps domain, mixed bypass and restricted inbound exclusion rules distinct', () => {
  for (const entry of ['localhost', '.corp.local', 'example.com.']) {
    expect(isValidListDomain(entry)).toBe(true);
    expect(isValidBypassEntry(entry)).toBe(true);
    expect(isValidInboundExcludeEntry(entry)).toBe(false);
  }
  for (const entry of ['192.0.2.1', '100.64.0.0/10', '2001:db8::1', 'fd00::/8']) {
    expect(isValidBypassEntry(entry)).toBe(true);
    expect(isValidMobileBypassEntry(entry)).toBe(true);
    expect(isValidInboundExcludeEntry(entry)).toBe(true);
  }
  for (const entry of ['0.0.0.0/0', '::/0']) {
    expect(isValidBypassEntry(entry)).toBe(true);
    expect(isValidMobileBypassEntry(entry)).toBe(false);
    expect(isValidInboundExcludeEntry(entry)).toBe(false);
  }
  for (const entry of ['224.0.0.0/4', 'fc00::/6']) {
    expect(isValidMobileBypassEntry(entry)).toBe(true);
    expect(isValidInboundExcludeEntry(entry)).toBe(false);
  }
  for (const entry of ['8.0.0.0/8', 'fc00::/7']) {
    expect(isValidInboundExcludeEntry(entry)).toBe(true);
  }
  for (const entry of ['https://example.com', 'not a host', '192.0.2.256', 'fd00::/129']) {
    expect(isValidBypassEntry(entry)).toBe(false);
    expect(isValidInboundExcludeEntry(entry)).toBe(false);
  }
  expect(isValidBypassEntry('<local>')).toBe(true);
  const proxyPatterns = importListEntryRows('10.*,192.168.*, *.local,10.*', []);
  expect(proxyPatterns.map(row => row.value)).toEqual(['10.*', '192.168.*', '*.local']);
  for (const row of proxyPatterns) expect(isValidBypassEntry(row.value)).toBe(true);
  expect(isValidListDomain('*.local')).toBe(false);
  expect(isValidListDomain('192.168.*')).toBe(false);
});

it('reports equivalent suffixes, addresses and prefixes without discarding their original rows', () => {
  expect(dnsSuffixIdentity('Example.ORG.')).toBe(dnsSuffixIdentity('example.org'));
  expect(dnsSuffixIdentity('.Example.ORG.')).not.toBe(dnsSuffixIdentity('example.org'));
  expect(inboundExcludeIdentity('2001:db8::1')).toBe(inboundExcludeIdentity('2001:0db8:0:0:0:0:0:1/128'));
  expect(inboundExcludeIdentity('192.0.2.17/24')).toBe(inboundExcludeIdentity('192.0.2.0/24'));
  expect(bypassEntryIdentity('192.0.2.1')).not.toBe(bypassEntryIdentity('192.0.2.1/32'));
  expect(bypassEntryIdentity('2001:0DB8:FFFF::/32')).toBe(bypassEntryIdentity('2001:db8::/32'));
  expect(dnsUpstreamIdentity('https://[2001:0db8::1]:443/dns-query')).toBe(dnsUpstreamIdentity('https://[2001:db8::1]'));
  expect(dnsUpstreamIdentity('https://1.1.1.1/dns-query?foo=a')).not.toBe(dnsUpstreamIdentity('https://1.1.1.1/dns-query?foo=b'));
  expect(dnsUpstreamIdentity('tls://1.1.1.1')).not.toBe(dnsUpstreamIdentity('udp://1.1.1.1'));
  const duplicates: string[] = [];
  const existing = listEntryRows(['Example.ORG.', 'example.org']);
  const rows = importListEntryRows('EXAMPLE.ORG,.local,.LOCAL.', existing, undefined, dnsSuffixIdentity,
    value => { duplicates.push(value); });
  expect(rows.map(row => row.value)).toEqual(['Example.ORG.', 'example.org', '.local']);
  expect(rows[0]).toBe(existing[0]);
  expect(rows[1]).toBe(existing[1]);
  expect(duplicates).toEqual(['EXAMPLE.ORG', '.LOCAL.']);
});

describe('parseBulkEntries —— 真批量导入的解析与合并', () => {
  it('换行与逗号都是分隔符，条目去空白', () => {
    expect(parseBulkEntries('10.0.0.0/8\n 192.168.0.0/16 ,172.16.0.0/12', [])).toEqual([
      '10.0.0.0/8',
      '192.168.0.0/16',
      '172.16.0.0/12',
    ]);
  });

  it('空行/纯空白/连续分隔符一律丢弃（不再产生空框——正是旧实现的全部行为）', () => {
    expect(parseBulkEntries('a\n\n , \n,,b\n', [])).toEqual(['a', 'b']);
    // 反向锚点：粘贴纯空白必须什么都不加，而不是"加几个空的"。
    expect(parseBulkEntries('\n , \n', ['x'])).toEqual(['x']);
  });

  it('追加而非替换：既有条目原样保留在前', () => {
    expect(parseBulkEntries('c', ['a', 'b'])).toEqual(['a', 'b', 'c']);
  });

  it('与既有条目去重，大小写不敏感（域名/DoH URL 场景）', () => {
    expect(parseBulkEntries('Example.COM\nnew.com', ['example.com'])).toEqual([
      'example.com',
      'new.com',
    ]);
  });

  it('批内互相去重（同一次粘贴里出现两遍只进一条）', () => {
    expect(parseBulkEntries('a\nA\na', [])).toEqual(['a']);
  });

  it('既有的空行不吃掉粘贴内容的第一条（去重基准剔空串）', () => {
    // 用户点过「添加」留下一个空框后再粘贴 —— 空框保留，粘贴内容照常进。
    expect(parseBulkEntries('a\nb', [''])).toEqual(['', 'a', 'b']);
  });

  it('尊重 max 上限：达到即停，不报错也不越界（对齐「添加」按钮的 atCap 语义）', () => {
    expect(parseBulkEntries('a\nb\nc', [], 2)).toEqual(['a', 'b']);
    expect(parseBulkEntries('a\nb', ['x'], 1)).toEqual(['x']);
    // max 未给 = 无上限。
    expect(parseBulkEntries('a\nb\nc', []).length).toBe(3);
  });

  it('不修改入参数组（调用方拿到的是新列表，旧引用不被就地改写）', () => {
    const existing = ['a'];
    const out = parseBulkEntries('b', existing);
    expect(existing).toEqual(['a']);
    expect(out).not.toBe(existing);
  });
});


it('DNS bulk identity preserves URL path/query case without changing generic list semantics', async () => {
  const { dnsUpstreamIdentity } = await import('./settings-dns-logic');
  expect(parseBulkEntries('A\na', [])).toEqual(['A']);
  const lines = ['https://DNS.EXAMPLE:443/A?X=Y', 'https://dns.example/A?X=Y', 'https://dns.example/a?X=Y', 'https://dns.example/A?X=y'];
  expect(parseBulkEntries(lines.join('\n'), [], undefined, dnsUpstreamIdentity)).toEqual([lines[0], lines[2], lines[3]]);
});

describe('identified bulk import preserves existing row provenance', () => {
  it('keeps raw old duplicates and their IDs; only appended entries have no persisted ID', () => {
    const rows = listEntryRows(['tls://1.1.1.1', ' tls://1.1.1.1:853 '], ['a', 'b']);
    const result = importListEntryRows('tls://1.1.1.1:853\nudp://9.9.9.9', rows, undefined, dnsUpstreamIdentity);
    expect(result.slice(0, 2)).toEqual(rows);
    expect(result[0]).toBe(rows[0]);
    expect(result[1]).toBe(rows[1]);
    expect(result[2]).toMatchObject({ value: 'udp://9.9.9.9', id: undefined });
    expect(new Set(result.map(row => row.key)).size).toBe(3);
    const previous = rows.map(row => ({ id: row.id!, spec: row.value }));
    const edits = result.map(row => ({ id: row.id, spec: row.value }));
    expect(editNodeResolverInventory(previous, ['b'], edits, () => 'new')).toEqual({ ok: true, custom: [previous[0], { id: 'new', spec: 'udp://9.9.9.9' }], pool: ['a'] });
    expect(editNodeResolverInventory(previous, ['b'], edits, () => 'new', { sources: listEntrySources(result) })).toMatchObject({
      ok: true,
      custom: [previous[0], { id: 'b', spec: 'tls://1.1.1.1:853' }, { id: 'new', spec: 'udp://9.9.9.9' }],
      pool: ['b'],
    });
    expect(rows[1].value).toBe(' tls://1.1.1.1:853 ');
  });
  it('retains legacy plain import/max behavior and does not allocate IDs', () => {
    const existing = listEntryRows(['a', '']);
    expect(importListEntryRows('A,b,c', existing, 3).map(row => row.value)).toEqual(parseBulkEntries('A,b,c', ['a', ''], 3));
    expect(importListEntryRows('b', existing).every(row => row.id === undefined)).toBe(true);
  });
});
