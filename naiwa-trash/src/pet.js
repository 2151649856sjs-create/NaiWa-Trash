import {invoke} from '@tauri-apps/api/core';
import {listen} from '@tauri-apps/api/event';
import {getCurrentWindow, currentMonitor, primaryMonitor} from '@tauri-apps/api/window';
import {LogicalSize, PhysicalPosition, PhysicalSize} from '@tauri-apps/api/dpi';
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
  // 挑一条离目标最近的屏幕边，把起点放在画面外，看起来就是从边缘跑进来
  function edgeStart(tx, ty, size, monitor) {
    const mx = monitor.position.x, my = monitor.position.y;
    const mw = monitor.size.width, mh = monitor.size.height;
    const cx = tx + size.width / 2, cy = ty + size.height / 2;
    const nearest = [
      { side: 'l', gap: cx - mx },
      { side: 'r', gap: mx + mw - cx },
      { side: 't', gap: cy - my },
      { side: 'b', gap: my + mh - cy },
    ].sort((a, b) => a.gap - b.gap)[0].side;
    if (nearest === 'l') return { x: mx - size.width - 8, y: ty };
    if (nearest === 'r') return { x: mx + mw + 8, y: ty };
    if (nearest === 't') return { x: tx, y: my - size.height - 8 };
    return { x: tx, y: my + mh + 8 };
  }

  // 跑向文件：优先用后端 UIA 找到的图标矩形，找不到才退回鼠标位置。
  async function runToFile(notice) {
    const cfg = defaults.runtime.summon;
    const size = await windowHandle.outerSize();
    let monitor = await currentMonitor().catch(() => null);
    if (!monitor) monitor = await primaryMonitor().catch(() => null);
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
    let fromX, fromY;
    if (monitor) {
      const minX = monitor.position.x + 6;
      const maxX = monitor.position.x + monitor.size.width - size.width - 6;
      const minY = monitor.position.y + 6;
      const maxY = monitor.position.y + monitor.size.height - size.height - 6;
      tx = Math.min(Math.max(tx, minX), Math.max(minX, maxX));
      ty = Math.min(Math.max(ty, minY), Math.max(minY, maxY));
      const start = edgeStart(tx, ty, size, monitor);
      try {
        await invoke('jump_to', {x: Math.round(start.x), y: Math.round(start.y)});
        fromX = start.x; fromY = start.y;
        await new Promise(resolve => setTimeout(resolve, 120)); // 让窗口先在边缘露出一角
      } catch { /* 放不到屏幕外就从当前位置起跑 */ }
    }
    if (fromX === undefined) {
      const current = await windowHandle.outerPosition();
      fromX = current.x; fromY = current.y;
    }
    // 跑得慢一点，好让奔跑姿势看得清
    const distance = Math.hypot(tx - fromX, ty - fromY);
    const ms = Math.min(cfg.run_max_ms,
      Math.max(cfg.run_min_ms, Math.round(distance / cfg.run_speed)));
    await controller.runTo(() => invoke('glide_to', {
      x: Math.round(tx), y: Math.round(ty), ms,
    }), cfg.look_ms);
  }

  // 气泡要地方落脚：临时把窗口往上"长高"，奶蛙在屏幕上的位置保持不动，
  // 多出来的顶部空间正好放气泡，不再遮脸。
  const BOX_HEIGHT = 104;
  let boxLift = 0;
  async function openBox() {
    const size = await windowHandle.outerSize();
    const pos = await windowHandle.outerPosition();
    const scale = await windowHandle.scaleFactor();
    let extra = Math.round(BOX_HEIGHT * scale);
    const monitor = (await currentMonitor().catch(() => null))
      || (await primaryMonitor().catch(() => null));
    if (monitor) {
      const room = pos.y - monitor.position.y - 8; // 上方还剩多少空间
      extra = Math.max(0, Math.min(extra, Math.round(room)));
    }
    if (extra > 0) {
      await windowHandle.setSize(new PhysicalSize(size.width, size.height + extra));
      await windowHandle.setPosition(new PhysicalPosition(pos.x, pos.y - extra));
      boxLift = extra;
    }
    confirmBox.classList.add('shown');
  }
  async function closeBox() {
    confirmBox.classList.remove('shown');
    if (!boxLift) return;
    const lift = boxLift;
    boxLift = 0;
    try {
      const size = await windowHandle.outerSize();
      const pos = await windowHandle.outerPosition();
      await windowHandle.setSize(new PhysicalSize(size.width, size.height - lift));
      await windowHandle.setPosition(new PhysicalPosition(pos.x, pos.y + lift));
    } catch { /* 还原失败不影响使用 */ }
  }

  async function askConfirm(notice) {
    if (summon) closeConfirm();
    summon = notice;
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
      controller.askAndWait(defaults.runtime.summon.ask_ms);
    }
    await openBox();
    windowHandle.setFocus().catch(() => {});
  }
  function closeConfirm() {
    summon = null;
    closeBox().catch(() => {});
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
