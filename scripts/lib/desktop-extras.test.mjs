import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { test } from 'node:test';

const read = path => readFileSync(new URL('../../app/src/' + path, import.meta.url), 'utf8');

test('desktop tray routes platform actions into the active host', () => {
  assert.match(read('slint_host/desktop.rs'), /let extras = Rc::new\(install_extras\(product, target\.clone\(\)\)\?\)/);
  assert.match(read('slint_extras.rs'), /SystemTray::install\(&tray, ports\.tray_anchor\)/);
  const system = read('slint_extras/tray_system.rs');
  assert.match(system, /NativeTray::new\(initial, move \|rect\|[\s\S]+?host\.toggle\(anchor\(loop_, rect\)\)/);
  assert.match(system, /linux::install\(host, initial, anchor\)/);
  assert.match(read('slint_extras/tray_system/linux.rs'), /host\.run_system_menu_action\(action\)/);
});

test('the native popup seeds the runtime session and forwards frame-stamped actions', () => {
  const popup = read('slint_extras/update_popup.rs');
  assert.match(popup, /\.present_desktop_popup\(state,[\s\S]+?let _ = session\.seed\(state\)/);
  assert.match(popup, /panel\.on_action\(move \|input\| host\.dispatch\(input\)\)/);
});
