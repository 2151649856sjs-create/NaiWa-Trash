import {IdleStateMachine} from './idle-state-machine.js';
import {fartDurationMs} from './fart-duration.js';

export class PetController {
  constructor({animator, shredder, gas, runtime, recycle, notify, showBusy}) {
    Object.assign(this, {animator, shredder, gas, runtime, recycle, notify, showBusy});
    this.queue = [];
    this.running = false;
    this.current = null;
    this.hovering = false;
    this.mode = 'idle';
    this.idleState = new IdleStateMachine(animator, runtime.idle, notify);
  }

  idle() {
    this.mode = 'idle';
    this.idleState.start();
  }

  async hover(active) {
    this.hovering = active;
    if (active) this.interrupt();
    if (this.running) return;
    if (active && this.mode !== 'hover') {
      this.idleState.stop();
      this.mode = 'hover';
      const completed = await this.animator.play('mouth-open');
      if (completed && this.hovering && !this.running) this.animator.play('mouth-hold', {loop: true});
    } else if (!active && this.mode === 'hover') {
      this.mode = 'closing';
      const completed = await this.animator.play('mouth-close');
      if (completed && !this.running && !this.hovering) this.idle();
    }
  }

  interrupt() {
    if (this.current?.interruptible) this.animator.stop();
  }

  enqueue(task, {interruptible = false} = {}) {
    this.queue.push({run: task, interruptible});
    if (!this.running) this.drain();
  }

  async drain() {
    this.running = true;
    this.idleState.stop();
    this.showBusy(true);
    while (this.queue.length) {
      this.mode = 'busy';
      this.current = this.queue.shift();
      try { await this.current.run(); }
      catch (error) {
        this.notify(String(error));
        await this.animator.play('surprised');
      }
    }
    this.current = null;
    this.running = false;
    this.showBusy(false);
    this.mode = 'idle';
    if (this.hovering) this.hover(true); else this.idle();
  }

  // 播一段动作，最多播 ms 毫秒就收住（素材比这长时用）
  async playFor(id, ms) {
    const playing = this.animator.play(id);
    if (!ms) { await playing; return; }
    let timer;
    await Promise.race([playing, new Promise(resolve => { timer = setTimeout(resolve, ms); })]);
    clearTimeout(timer);
    this.animator.stop();
    await playing.catch(() => {});
  }

  // 被右键召唤：一路小跑过去，站定了低头打量一下
  async runTo(glide, lookMs) {
    this.hovering = false;
    this.interrupt();
    this.idleState.stop();
    this.mode = 'busy';
    this.running = true;
    this.showBusy(true);
    try {
      // 跑动循环；万一素材里没有 run，退回跳跃，别让整段流程断掉
      const running = this.animator.play('run', {loop: true})
        .catch(() => this.animator.play('jump', {loop: true}));
      try { await glide(); } finally {
        this.animator.stop();
        await running.catch(() => {});
      }
      await this.playFor('think', lookMs);
    } finally {
      this.running = false;
      this.showBusy(false);
    }
  }

  // 看清了 → 抬头 → 就这么盯着你等回答（眨眼循环，直到被确认或取消打断）
  askAndWait(askMs) {
    this.enqueue(async () => {
      await this.playFor('surprised', askMs);
      await this.animator.play('blink', {loop: true});
    }, {interruptible: true});
  }

  feed(token, count) {
    this.hovering = false;
    this.interrupt();
    this.enqueue(async () => {
      this.notify('正在接住 ' + count + ' 项文件…');
      await this.animator.play('mouth-open');
      this.animator.play('mouth-hold', {loop: true});
      const result = await this.recycle(token);
      if (result.accepted.length) {
        await this.shredder.eat(result.accepted);
        await this.animator.play('mouth-close');
        this.notify('已吃掉 ' + result.accepted.length + ' 项，放进系统废纸篓了');
        if (result.reaction) await this.laugh(result.reaction);
      }
      if (result.failures.length) {
        const failed = result.failures.map(item => item.name + '：' + item.message).join('\n');
        this.notify('这些文件没有回收成功：\n' + failed);
        await this.animator.play('surprised');
      }
      if (result.warning) this.notify(result.warning);
    });
  }

  // 大笑：素材本身约 5.6 秒，但配音更长，play() 会一直循环到音频结束。
  // 这里按 laugh_max_ms 硬截断，再补一个收尾动作，免得笑到一半僵住。
  async laugh(id) {
    const cap = this.runtime.laugh_max_ms;
    const playing = this.animator.play(id);
    if (!cap) { await playing; return; }
    let timer;
    await Promise.race([playing, new Promise(resolve => { timer = setTimeout(resolve, cap); })]);
    clearTimeout(timer);
    this.animator.stop();
    await playing.catch(() => {});
    const tail = this.runtime.laugh_tail_action;
    if (tail) { try { await this.animator.play(tail); } catch { /* 没有这个动作就跳过 */ } }
  }

  // 用户点了「不对，搞错了」：先把"等你回答"的眨眼停掉，再歪头想一下
  dismissed() {
    this.interrupt();
    this.enqueue(() => this.animator.play('think'), {interruptible: true});
  }

  cleaned(result) {
    this.enqueue(async () => {
      this.notify('清理完成，减少 ' + result.removed_items + ' 项');
      const durationMs = fartDurationMs(result.removed_items, this.runtime.fart);
      await this.animator.play('fart', {durationMs,
        onCycleChange: active => active ? this.gas.start() : this.gas.stop()});
      if (result.warning) this.notify(result.warning);
    }, {interruptible: true});
  }

  clicked() {
    if (this.running) return;
    this.enqueue(() => this.animator.play(this.runtime.interaction.click_action));
  }
}
