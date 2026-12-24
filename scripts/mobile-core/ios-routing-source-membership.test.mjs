import assert from 'node:assert/strict';
import { readdirSync, readFileSync } from 'node:fs';
import test from 'node:test';

const apple = new URL('../../app/mobile/apple/', import.meta.url);
const read = name => readFileSync(new URL(name, apple), 'utf8');
const pbx = read('polaris.xcodeproj/project.pbxproj').replaceAll('\r\n', '\n');
const id = '[A-F0-9]{24}';

// Follow real OpenStep object references, never "in Sources" comments.
function section(project, type) {
  const start = '/* Begin ' + type + ' section */';
  const end = '/* End ' + type + ' section */';
  const from = project.indexOf(start);
  const to = project.indexOf(end);
  assert.ok(from !== -1 && to > from, 'missing ' + type);
  const rows = project.slice(from, to).matchAll(new RegExp(
    '^\\t\\t(' + id + ')(?: /\\*[^\\n]*\\*/)? = \\{([^\\n]*?\\};|[\\s\\S]*?\\n\\t\\t\\};)$', 'gm'));
  return new Map([...rows].map(([, key, body]) => [key, body]));
}
const fields = body => body.replace(/\/\*[^\n]*?\*\//g, '');
function value(body, key) {
  return new RegExp('\\b' + key + ' = "?([^;"\\n]+)"?;').exec(fields(body))?.[1].trim();
}
function references(body, key) {
  const array = new RegExp('\\b' + key + ' = \\(([\\s\\S]*?)\\);').exec(fields(body));
  assert.ok(array, 'missing ' + key + ' references');
  return [...array[1].matchAll(new RegExp('\\b' + id + '\\b', 'g'))].map(([ref]) => ref);
}
function one(values, description) {
  assert.equal(values.length, 1, description);
  return values[0];
}

const paths = ['polaris_iOS/QuickRouting.swift', 'QuickControls/QuickConnection.swift',
  'QuickControls/QuickRoutingIntent.swift'];

function inspect(project) {
  const groups = section(project, 'PBXGroup');
  const refs = section(project, 'PBXFileReference');
  const builders = section(project, 'PBXBuildFile');
  const phases = section(project, 'PBXSourcesBuildPhase');
  const targets = section(project, 'PBXNativeTarget');
  const selected = paths.map(path => {
    const [folder, file] = path.split('/');
    const parent = one([...groups].filter(([, body]) => value(body, 'path') === folder), folder)[1];
    return one(references(parent, 'children').filter(ref => refs.has(ref)
      && value(refs.get(ref), 'path') === file && value(refs.get(ref), 'sourceTree') === '<group>'), path);
  });
  const findTarget = name => {
    const target = one([...targets].filter(([, body]) => value(body, 'name') === name), name)[1];
    const phase = one(references(target, 'buildPhases').filter(ref => phases.has(ref)), name + ' Sources');
    const edges = references(phases.get(phase), 'files').map(build => {
      assert.ok(builders.has(build), 'unresolved PBXBuildFile: ' + build);
      return { build, ref: value(builders.get(build), 'fileRef') };
    });
    return { phase: phases.get(phase), edges };
  };
  const app = findTarget('polaris_iOS');
  const widget = findTarget('polaris_QuickControls');
  const tunnel = findTarget('polaris_PacketTunnel');
  const counts = src => selected.map(ref => src.edges.filter(row => row.ref === ref).length);
  assert.deepEqual([counts(app), counts(widget), counts(tunnel)], [[1, 0, 1], [0, 1, 1], [0, 0, 0]],
    'App/widget/tunnel Swift routing source ownership differs');
  const services = '../../../crates/ios-services/ios/Sources/';
  const compiled = target => target.edges.map(({ref}) => refs.get(ref))
    .filter(file => value(file, 'sourceTree') === 'SOURCE_ROOT')
    .map(file => value(file, 'path')).filter(path => path.startsWith(services))
    .map(path => path.slice(services.length)).sort();
  assert.deepEqual(compiled(app), readdirSync(new URL(services, apple)).filter(name => name.endsWith('.swift')).sort());
  for (const ext of [widget, tunnel]) assert.deepEqual(compiled(ext), ['VpnEvidence.swift']);
  return { app, widget, tunnel, selected, builders };
}

test('formal Apple routing resolves the App Rust caller and extension fallback separately', () => {
  inspect(pbx);
  assert.match(read(paths[0]), /polaris_set_routing\(mode,/);
  assert.match(read(paths[1]), /func setRouting\(_:\s*String\) async -> Bool \{ false \}/);
  assert.match(read(paths[2]), /let done = await setRouting\(mode\)[\s\S]*?if !done \{ return .result\(opensIntent: OpenPolarisIntent\(\)\) \}/);
});

test('routing ownership rejects cross-target objects, omissions, duplicates and misleading comments', () => {
  const { app, widget, tunnel, selected, builders } = inspect(pbx);
  const of = (target, index) => target.edges.find(({ ref }) => ref === selected[index]).build;
  const add = (target, build) => pbx.replace(target.phase, target.phase.replace('files = (', 'files = (\n\t\t\t\t' + build + ','));
  const remove = (target, build) => pbx.replace(target.phase, target.phase.replace(new RegExp('^\\t{4}' + build + '[^\\n]*\\n', 'm'), ''));
  const appBridge = builders.get(of(app, 0));
  for (const bad of [
    add(widget, of(app, 0)),
    add(tunnel, of(app, 2)),
    remove(widget, of(widget, 1)),
    add(app, of(app, 2)),
    pbx.replace(appBridge, appBridge.replace(selected[0], selected[1])),
  ]) {
    assert.notEqual(bad, pbx);
    assert.throws(() => inspect(bad), /Swift routing source ownership differs/);
  }
});
