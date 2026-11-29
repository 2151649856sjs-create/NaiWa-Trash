import {invoke} from '@tauri-apps/api/core';
import {listen} from '@tauri-apps/api/event';
import {getCurrentWindow, currentMonitor} from '@tauri-apps/api/window';
import {LogicalSize} from '@tauri-apps/api/dpi';
import defaults from '../config/defaults.json';
import {FrameAnimator} from './animator.js';
import {Shredder} from './shredder.js';
import {PetController} from './controller.js';
import {bindPetGesture} from './pet-gesture.js';
import {GasJet} from './gas-jet.js';
import './pet.css';

const pet = document.querySelector('#pet');
const stage = document.querySelector('#stage');
const toast = document.querySelector('#toast');
const windowHandle = getCurrentWindow();
let toastTimer;
function notify(message) {
  toast.textContent = message;
  toast.classList.add('shown');
  clearTimeout(toastTimer);
  toastTimer = setTimeout(() => toast.classList.remove('shown'), defaults.runtime.toast_duration_ms);
}
const invokeAction = (command, args) => invoke(command, args).catch(error => notify(String(error)));
document.querySelector('#settings').addEventListener('click', () => invokeAction('show_settings'));
document.querySelector('#hide').addEventListener('click', () => invokeAction('hide_pet'));
stage.addEventListener('contextmenu', event => {
  event.preventDefault();
  invokeAction('show_settings');
});
document.querySelector('#move').addEventListener('pointerdown', event => {
  if (event.button !== 0) return;
  event.preventDefault();
  windowHandle.startDragging().catch(error => notify(String(error)));
});

async function main() {
  const catalog = await fetch('./pet/catalog.json').then(response => response.json());
  const animator = new FrameAnimator(pet, catalog, './pet/', notify);
  await animator.preload();
  const controller = new PetController({
    animator, runtime: defaults.runtime,
    gas: new GasJet(document.querySelector('#gas'), pet, defaults.runtime.fart.jet),
    shredder: new Shredder(document.querySelector('#shreds'), pet, defaults.runtime.shred),
    recycle: token => invoke('recycle_drop', {token}), notify,
    showBusy: value => stage.classList.toggle('busy', value),
  });
  bindPetGesture(pet, {
    distance: defaults.runtime.interaction.drag_threshold_px,
    drag: () => windowHandle.startDragging(),
    click: () => controller.clicked(), onError: notify,
  });
  let scale;
  let pixelRatio = await windowHandle.scaleFactor();
  async function updateState(state) {
    const nextScale = state.settings.pet_scale * defaults.runtime.pet.scale;
    if (scale === nextScale) return;
    scale = nextScale;
    document.documentElement.style.setProperty('--pet-width', defaults.runtime.pet.width * scale + 'px');
    document.documentElement.style.setProperty('--pet-height', defaults.runtime.pet.height * scale + 'px');
    await windowHandle.setSize(new LogicalSize(
      defaults.runtime.pet.window_width * scale, defaults.runtime.pet.window_height * scale,
    ));
    pixelRatio = await windowHandle.scaleFactor();
  }
  function hit(x, y) {
    const rect = pet.getBoundingClientRect();
    const px = x / pixelRatio, py = y / pixelRatio;
    return px >= rect.left && px <= rect.right && py >= rect.top && py <= rect.bottom;
  }
  const cleanup = [];
  cleanup.push(await windowHandle.onScaleChanged(({payload}) => { pixelRatio = payload.scaleFactor; }));
  cleanup.push(await windowHandle.onDragDropEvent(event => {
    const drop = event.payload;
    if (drop.type === 'enter' || drop.type === 'over') {
      const active = hit(drop.position.x, drop.position.y);
      stage.classList.toggle('hovering', active);
      controller.hover(active);
    } else if (drop.type === 'leave' || drop.type === 'drop') {
      stage.classList.remove('hovering');
      controller.hover(false);
    }
  }));
  cleanup.push(await listen('files-dropped', ({payload}) => {
    if (hit(payload.x, payload.y)) controller.feed(payload.token, payload.count);
    else invokeAction('discard_drop', {token: payload.token});
  }));
  // —— 右键「召唤奶蛙吃掉文件」后的确认闸门 ——
  const confirmBox = document.querySelector('#confirm');
  const confirmName = document.querySelector('#confirm-name');
  let summon = null;
  // 跑向文件：优先用后端 UIA 找到的图标矩形，找不到才退回鼠标位置。
  async function runToFile(notice) {
    const cfg = defaults.runtime.summon;
    const size = await windowHandle.outerSize();
    const current = await windowHandle.outerPosition();
    const monitor = await currentMonitor();
    const scale = monitor ? monitor.scaleFactor : 1;
    const target = notice.icon
      ? { cx: (notice.icon.left + notice.icon.right) / 2, cy: notice.icon.bottom }
      : { cx: notice.x, cy: notice.y };
    // 奶蛙在窗口里贴着底部，算出它头顶在窗口内的偏移，好让它正好站在图标下方
    const petHeight = parseFloat(
      getComputedStyle(document.documentElement).getPropertyValue('--pet-height')) || 208;
    const petTop = size.height - (petHeight + 14) * scale;
    let tx = target.cx - size.width / 2;
    let ty = target.cy + cfg.landing_gap * scale - petTop;
    if (monitor) {
      const minX = monitor.position.x + 6;
      const maxX = monitor.position.x + monitor.size.width - size.width - 6;
      const minY = monitor.position.y + 6;
      const maxY = monitor.position.y + monitor.size.height - size.height - 6;
      tx = Math.min(Math.max(tx, minX), Math.max(minX, maxX));
      ty = Math.min(Math.max(ty, minY), Math.max(minY, maxY));
    }
    // 路远就跑久一点，看起来更像在赶路
    const distance = Math.hypot(tx - current.x, ty - current.y);
    const ms = Math.min(cfg.run_max_ms, Math.max(cfg.run_ms, Math.round(distance / 1.6)));
    await controller.runTo(() => invoke('glide_to', {
      x: Math.round(tx), y: Math.round(ty), ms,
    }), cfg.look_ms);
  }

  async function askConfirm(notice) {
    if (summon) closeConfirm();
    summon = notice;
    document.title = 'DBG ' + JSON.stringify(notice);
    confirmName.textContent = notice.count > 1
      ? notice.name + ' 等 ' + notice.count + ' 项'
      : notice.name;
    const hasTarget = notice.icon
      ? Number.isFinite(notice.icon.left)
      : (Number.isFinite(notice.x) && Number.isFinite(notice.y));
    if (hasTarget) {
      try { await runToFile(notice); }
      catch (error) { notify(String(error)); }
      if (summon !== notice) return; // 跑步途中又被召唤了一次
      controller.spot();
    }
    confirmBox.classList.add('shown');
    windowHandle.setFocus().catch(() => {});
  }
  function closeConfirm() {
    confirmBox.classList.remove('shown');
    summon = null;
  }
  function decide(eat) {
    const notice = summon;
    // 还在跑的路上按回车不算数，等气泡真正出现才接受确认
    if (!notice || !confirmBox.classList.contains('shown')) return;
    closeConfirm();
    if (eat) controller.feed(notice.token, notice.count);
    else {
      invokeAction('discard_drop', {token: notice.token});
      notify('好，那这个先不动。');
      controller.dismissed();
    }
  }
  document.querySelector('#confirm-yes').addEventListener('click', () => decide(true));
  document.querySelector('#confirm-no').addEventListener('click', () => decide(false));
  window.addEventListener('keydown', event => {
    if (!summon) return;
    if (event.key === 'Enter') { event.preventDefault(); decide(true); }
    else if (event.key === 'Escape') { event.preventDefault(); decide(false); }
  });

  cleanup.push(await listen('summon-files', ({payload}) => {
    askConfirm(payload).catch(error => notify(String(error)));
  }));
  cleanup.push(await listen('cleanup-complete', ({payload}) => controller.cleaned(payload)));
  cleanup.push(await listen('operation-error', ({payload}) => notify(payload)));
  cleanup.push(await listen('state-changed', ({payload}) => updateState(payload).catch(error => notify(String(error)))));
  await updateState(await invoke('get_state'));
  window.addEventListener('pagehide', () => cleanup.forEach(unlisten => unlisten()), {once: true});
  // 首次启动就带着文件参数（第一次右键召唤）：等界面就绪再把气泡补上。
  const launchNotice = await invoke('take_launch_request').catch(() => null);
  if (launchNotice) await askConfirm(launchNotice).catch(error => notify(String(error)));
  controller.idle();
}
main().catch(error => notify('奶蛙启动失败：' + String(error)));
