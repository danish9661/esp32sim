//! Event Task Matrix: fifty channels routing a peripheral event to another peripheral's task
//! with no CPU involvement. Channel i fires its task when event `evt[i]` occurs, while enabled.
//!
//! Register layout (IDF v5.5.4 `components/soc/esp32{c6,p4}/register/soc/soc_etm_reg.h`):
//! channel-enable words at 0x00..0x18 (0/0xc direct, 0x4/0x10 set, 0x8/0x14 clear), per-channel
//! event/task id words at 0x18 + 8*i (+4), then CLK_EN and DATE. The P4 adds event/task trigger
//! status words from 0x1a8 (hw_ver3/soc/soc_etm_reg.h; ETM_LL_SUPPORT_STATUS in
//! hal/esp32p4/include/hal/etm_ll.h). Bases: DR_REG_SOC_ETM_BASE 0x60013000 on the C6
//! (soc/esp32c6/register/soc/reg_base.h:32), HPPERIPH1 + 0x15000 = 0x500d5000 on the P4
//! (soc/esp32p4/register/hw_ver3/soc/reg_base.h:10,101). Event/task ids are per-chip assignments
//! in soc/<chip>/include/soc/soc_etm_source.h (IDF v5.5.4); the decode below covers the ids the
//! IDF drivers use — GPTimer alarm events and start/stop/alarm-enable/reload/capture tasks,
//! systimer compares, GPIO edge events and set/clear/toggle tasks, MCPWM timer TEZ/TEP and
//! comparator TEA/TEB events and compare-update/sync/period-update tasks, the C6 APB SAR ADC
//! sample/start/stop tasks and the C6 GDMA start tasks. Every other id is unmodelled: enabling
//! such a channel warns once.
use crate::device::{Device, WriteEffect};
use crate::regram::RegRam;

pub const ETM_CHANNELS: usize = 50;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum EtmLayout {
    /// ESP32-C6 (and H2, whose soc_etm_source.h is identical): 50 channels, no status registers.
    C6,
    /// ESP32-P4: 50 channels, per-id trigger status registers, two MCPWM groups, both timers
    /// of each timer group carry ETM ids.
    P4,
}

/// A modelled ETM event id, decoded for one chip (`soc_etm_source.h`, IDF v5.5.4).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum EtmEvent {
    GpioRise(u8),
    GpioFall(u8),
    GpioAny(u8),
    /// Timer-group alarm match (the only GPTimer event type, GPTIMER_ETM_EVENT_ALARM_MATCH).
    GptimerAlarm { group: u8, timer: u8 },
    SystimerCmp(u8),
    McpwmTez { group: u8, timer: u8 },
    McpwmTep { group: u8, timer: u8 },
    McpwmCmp { group: u8, oper: u8, cmp: u8 },
}

/// A modelled ETM task id, decoded for one chip (`soc_etm_source.h`, IDF v5.5.4).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum EtmTask {
    GpioSet(u8),
    GpioClear(u8),
    GpioToggle(u8),
    GptimerStart { group: u8, timer: u8 },
    GptimerStop { group: u8, timer: u8 },
    GptimerEnAlarm { group: u8, timer: u8 },
    GptimerReload { group: u8, timer: u8 },
    GptimerCapture { group: u8, timer: u8 },
    McpwmSync { group: u8, timer: u8 },
    McpwmPeriodUp { group: u8, timer: u8 },
    McpwmCmprUp { group: u8, oper: u8, cmp: u8 },
    /// APB SAR ADC sample trigger (the shared model has one controller word; the unit is
    /// carried for the register write only).
    AdcSample(u8),
    AdcStart(u8),
    AdcStop(u8),
    GdmaInStart(u8),
    GdmaOutStart(u8),
}

pub struct Etm {
    pub layout: EtmLayout,
    evt: [u8; ETM_CHANNELS],
    task: [u8; ETM_CHANNELS],
    /// Bit i = channel i enabled (50 channels fit one word; the AD0/AD1 split is at 32).
    ena: u64,
    /// P4 only: EVT_ST / TASK_ST words, bit (id % 32) of word (id / 32).
    pub evt_st: [u32; 8],
    pub task_st: [u32; 8],
    /// Channels already warned about for an unmodelled event or task.
    pub warned: u64,
    date: u32,
    ram: RegRam,
    pub dbg: bool,
}
impl Etm {
    pub fn new(layout: EtmLayout) -> Self {
        // SOC_ETM_DATE defaults: 35664018 (esp32c6 soc_etm_reg.h), 36712497 (esp32p4 hw_ver3).
        let date = match layout { EtmLayout::C6 => 35_664_018, EtmLayout::P4 => 36_712_497 };
        Etm { layout, evt: [0; ETM_CHANNELS], task: [0; ETM_CHANNELS], ena: 0, evt_st: [0; 8], task_st: [0; 8], warned: 0, date, ram: RegRam::new(), dbg: false }
    }
    pub fn reset(&mut self) { *self = Self::new(self.layout); }
    pub fn channel(&self, ch: usize) -> (u8, u8, bool) { (self.evt[ch], self.task[ch], self.enabled(ch)) }
    pub fn enabled(&self, ch: usize) -> bool { self.ena >> ch & 1 != 0 }
    pub fn any_enabled(&self) -> bool { self.ena != 0 }

    /// Decode an event id for this chip; None = no modelled source (including id 0).
    pub fn decode_event(&self, id: u8) -> Option<EtmEvent> {
        match id {
            1..=8 => Some(EtmEvent::GpioRise(id - 1)),
            9..=16 => Some(EtmEvent::GpioFall(id - 9)),
            17..=24 => Some(EtmEvent::GpioAny(id - 17)),
            _ => match self.layout {
                EtmLayout::C6 => match id {
                    // TIMER{group}_EVT_CNT_CMP_TIMER0 (only timer 0 has an ETM event here,
                    // hal/esp32c6/include/hal/timer_ll.h TIMER_LL_ETM_EVENT_TABLE [2][1]).
                    48 => Some(EtmEvent::GptimerAlarm { group: 0, timer: 0 }),
                    49 => Some(EtmEvent::GptimerAlarm { group: 1, timer: 0 }),
                    50..=52 => Some(EtmEvent::SystimerCmp(id - 50)),
                    // MCPWM_EVT_TIMER{t}_TEZ/TEP, MCPWM_EVT_OP{o}_TE{A,B} (one group).
                    61..=63 => Some(EtmEvent::McpwmTez { group: 0, timer: id - 61 }),
                    64..=66 => Some(EtmEvent::McpwmTep { group: 0, timer: id - 64 }),
                    67..=69 => Some(EtmEvent::McpwmCmp { group: 0, oper: id - 67, cmp: 0 }),
                    70..=72 => Some(EtmEvent::McpwmCmp { group: 0, oper: id - 70, cmp: 1 }),
                    _ => None,
                },
                EtmLayout::P4 => match id {
                    53 => Some(EtmEvent::GptimerAlarm { group: 0, timer: 0 }),
                    54 => Some(EtmEvent::GptimerAlarm { group: 0, timer: 1 }),
                    55 => Some(EtmEvent::GptimerAlarm { group: 1, timer: 0 }),
                    56 => Some(EtmEvent::GptimerAlarm { group: 1, timer: 1 }),
                    57..=59 => Some(EtmEvent::SystimerCmp(id - 57)),
                    // MCPWM{g}_EVT_TIMER{t}_TEZ/TEP (63 + 36*g / 66 + 36*g), OP{o}_TE{A,B}.
                    63..=65 => Some(EtmEvent::McpwmTez { group: 0, timer: id - 63 }),
                    66..=68 => Some(EtmEvent::McpwmTep { group: 0, timer: id - 66 }),
                    69..=71 => Some(EtmEvent::McpwmCmp { group: 0, oper: id - 69, cmp: 0 }),
                    72..=74 => Some(EtmEvent::McpwmCmp { group: 0, oper: id - 72, cmp: 1 }),
                    99..=101 => Some(EtmEvent::McpwmTez { group: 1, timer: id - 99 }),
                    102..=104 => Some(EtmEvent::McpwmTep { group: 1, timer: id - 102 }),
                    105..=107 => Some(EtmEvent::McpwmCmp { group: 1, oper: id - 105, cmp: 0 }),
                    108..=110 => Some(EtmEvent::McpwmCmp { group: 1, oper: id - 108, cmp: 1 }),
                    _ => None,
                },
            },
        }
    }

    /// Decode a task id for this chip; None = no modelled target (including id 0).
    pub fn decode_task(&self, id: u8) -> Option<EtmTask> {
        match id {
            1..=8 => Some(EtmTask::GpioSet(id - 1)),
            9..=16 => Some(EtmTask::GpioClear(id - 9)),
            17..=24 => Some(EtmTask::GpioToggle(id - 17)),
            _ => match self.layout {
                EtmLayout::C6 => match id {
                    // TIMER{g}_TASK_CNT_{START,ALARM_START,CNT_STOP,RELOAD,CAP}_TIMER0 at
                    // 88/90/92/94/96 (g0), +1 (g1); only timer 0 (timer_ll.h [2][1]).
                    88 => Some(EtmTask::GptimerStart { group: 0, timer: 0 }),
                    89 => Some(EtmTask::GptimerStart { group: 1, timer: 0 }),
                    90 => Some(EtmTask::GptimerEnAlarm { group: 0, timer: 0 }),
                    91 => Some(EtmTask::GptimerEnAlarm { group: 1, timer: 0 }),
                    92 => Some(EtmTask::GptimerStop { group: 0, timer: 0 }),
                    93 => Some(EtmTask::GptimerStop { group: 1, timer: 0 }),
                    94 => Some(EtmTask::GptimerReload { group: 0, timer: 0 }),
                    95 => Some(EtmTask::GptimerReload { group: 1, timer: 0 }),
                    96 => Some(EtmTask::GptimerCapture { group: 0, timer: 0 }),
                    97 => Some(EtmTask::GptimerCapture { group: 1, timer: 0 }),
                    // MCPWM_TASK_CMPR{o}_{A,B}_UP (102 + o / 105 + o), TIMER{t}_SYN
                    // (109 + t), TIMER{t}_PERIOD_UP (112 + t).
                    102..=104 => Some(EtmTask::McpwmCmprUp { group: 0, oper: id - 102, cmp: 0 }),
                    105..=107 => Some(EtmTask::McpwmCmprUp { group: 0, oper: id - 105, cmp: 1 }),
                    109..=111 => Some(EtmTask::McpwmSync { group: 0, timer: id - 109 }),
                    112..=114 => Some(EtmTask::McpwmPeriodUp { group: 0, timer: id - 112 }),
                    // ADC_TASK_{SAMPLE0,SAMPLE1,START0,STOP0} (124..127).
                    124 => Some(EtmTask::AdcSample(0)),
                    125 => Some(EtmTask::AdcSample(1)),
                    126 => Some(EtmTask::AdcStart(0)),
                    127 => Some(EtmTask::AdcStop(0)),
                    // GDMA_TASK_{IN,OUT}_START_CH{c} (159..164). The P4 layout decodes no
                    // DMA tasks: its PDMA blocks are two other models and a bare LINK start
                    // there does not run a transfer in this emulator.
                    159..=161 => Some(EtmTask::GdmaInStart(id - 159)),
                    162..=164 => Some(EtmTask::GdmaOutStart(id - 162)),
                    _ => None,
                },
                EtmLayout::P4 => match id {
                    // TG{g}_TASK_CNT_{START,ALARM_START,STOP,RELOAD,CAP}_TIMER{t}:
                    // g0 at 93 + 5*t, g1 at 103 + 5*t.
                    93..=112 => {
                        let r = id - 93;
                        let (group, timer) = (r / 10, (r % 10) / 5);
                        Some(match r % 5 {
                            0 => EtmTask::GptimerStart { group, timer },
                            1 => EtmTask::GptimerEnAlarm { group, timer },
                            2 => EtmTask::GptimerStop { group, timer },
                            3 => EtmTask::GptimerReload { group, timer },
                            _ => EtmTask::GptimerCapture { group, timer },
                        })
                    }
                    // MCPWM{g}_TASK_CMPR{o}_{A,B}_UP (113 + 22*g / 116 + 22*g),
                    // TIMER{t}_SYN (120 + 22*g), TIMER{t}_PERIOD_UP (123 + 22*g).
                    113..=115 => Some(EtmTask::McpwmCmprUp { group: 0, oper: id - 113, cmp: 0 }),
                    116..=118 => Some(EtmTask::McpwmCmprUp { group: 0, oper: id - 116, cmp: 1 }),
                    120..=122 => Some(EtmTask::McpwmSync { group: 0, timer: id - 120 }),
                    123..=125 => Some(EtmTask::McpwmPeriodUp { group: 0, timer: id - 123 }),
                    135..=137 => Some(EtmTask::McpwmCmprUp { group: 1, oper: id - 135, cmp: 0 }),
                    138..=140 => Some(EtmTask::McpwmCmprUp { group: 1, oper: id - 138, cmp: 1 }),
                    142..=144 => Some(EtmTask::McpwmSync { group: 1, timer: id - 142 }),
                    145..=147 => Some(EtmTask::McpwmPeriodUp { group: 1, timer: id - 145 }),
                    // ADC_TASK_* (157..160) unmodelled: the P4 mounts no SAR ADC model.
                    _ => None,
                },
            },
        }
    }

    fn maybe_warn(&mut self, ch: usize) {
        if !self.enabled(ch) || (self.evt[ch] == 0 && self.task[ch] == 0) { return; }
        if self.warned >> ch & 1 != 0 { return; }
        let (e, t) = (self.evt[ch], self.task[ch]);
        if self.decode_event(e).is_none() || self.decode_task(t).is_none() {
            self.warned |= 1 << ch;
            eprintln!("[etm] channel {ch} enabled with unmodelled event {e} / task {t}");
        }
    }
    fn set_enabled(&mut self, word: usize, bits: u32, on: bool) {
        for b in 0..32u32 {
            let ch = word * 32 + b as usize;
            if ch >= ETM_CHANNELS || bits >> b & 1 == 0 { continue; }
            let m = 1u64 << ch;
            if on { self.ena |= m; } else { self.ena &= !m; self.warned &= !m; }
            if on { self.maybe_warn(ch); }
        }
    }

    /// Tasks of every enabled channel wired to `event_id` (status bits marked on the P4),
    /// returned before any task runs so the caller can execute them against other devices
    /// without holding this device borrowed.
    pub fn take_tasks(&mut self, event_id: u8) -> ([u8; ETM_CHANNELS], usize) {
        let mut out = [0u8; ETM_CHANNELS];
        let mut n = 0usize;
        if self.layout == EtmLayout::P4 && event_id != 0 {
            self.evt_st[(event_id / 32) as usize] |= 1u32 << (event_id % 32);
        }
        for ch in 0..ETM_CHANNELS {
            if self.enabled(ch) && self.evt[ch] == event_id && self.task[ch] != 0 {
                if self.layout == EtmLayout::P4 {
                    let t = self.task[ch];
                    self.task_st[(t / 32) as usize] |= 1u32 << (t % 32);
                }
                out[n] = self.task[ch];
                n += 1;
            }
        }
        (out, n)
    }
}

impl Device for Etm {
    fn read(&mut self, off: u32) -> u32 {
        match off {
            0x00 => self.ena as u32,
            0x0c => (self.ena >> 32) as u32,
            0x04 | 0x08 | 0x10 | 0x14 => 0,                       // SET/CLR are write-only
            0x18..=0x1a4 => {
                let i = ((off - 0x18) / 8) as usize;
                if (off - 0x18).is_multiple_of(8) { self.evt[i] as u32 } else { self.task[i] as u32 }
            }
            _ if self.layout == EtmLayout::P4 => match off {
                0x1a8..=0x21f => {
                    let r = off - 0x1a8;
                    if r % 8 == 4 { 0 } else if r < 0x40 { self.evt_st[(r / 8) as usize] } else { self.task_st[((r - 0x40) / 8) as usize] }
                }
                0x224 => self.date,
                _ => self.ram.read(off),
            },
            0x1a8 => self.ram.read(off),                          // C6 CLK_EN
            0x1ac => self.date,                                   // C6 DATE
            _ => self.ram.read(off),
        }
    }
    fn write(&mut self, off: u32, v: u32) -> WriteEffect {
        match off {
            0x00 => { let removed = self.ena & !(v as u64); self.warned &= !removed; self.ena &= v as u64; self.set_enabled(0, v, true); }
            0x0c => { let removed = (self.ena >> 32) & !(v as u64); self.warned &= !(removed << 32); self.ena = (self.ena & 0xffff_ffff) | ((v as u64) << 32); self.set_enabled(1, v, true); }
            0x04 => self.set_enabled(0, v, true),
            0x08 => self.set_enabled(0, v, false),
            0x10 => self.set_enabled(1, v, true),
            0x14 => self.set_enabled(1, v, false),
            0x18..=0x1a4 => {
                let i = ((off - 0x18) / 8) as usize;
                let value = (v & 0xff) as u8;
                if (off - 0x18).is_multiple_of(8) { self.evt[i] = value; } else { self.task[i] = value; }
                self.warned &= !(1u64 << i);
                self.maybe_warn(i);
            }
            _ if self.layout == EtmLayout::P4 && (0x1a8..=0x21f).contains(&off) && (off - 0x1a8) % 8 == 4 => {
                let r = off - 0x1a8;
                if r < 0x40 { self.evt_st[(r / 8) as usize] &= !v; } else { self.task_st[((r - 0x40) / 8) as usize] &= !v; }
            }
            0x1ac if self.layout == EtmLayout::C6 => self.date = v & 0x0fff_ffff,
            0x224 if self.layout == EtmLayout::P4 => self.date = v & 0x0fff_ffff,
            _ => { self.ram.write(off, v); }
        }
        WriteEffect::NONE
    }
    fn debug(&mut self, on: bool) { self.dbg = on; }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn wire(e: &mut Etm, ch: usize, evt: u8, task: u8) {
        e.write(0x18 + 8 * ch as u32, evt as u32);
        e.write(0x18 + 8 * ch as u32 + 4, task as u32);
        if ch < 32 { e.write(0x04, 1 << ch); } else { e.write(0x10, 1 << (ch - 32)); }
    }

    #[test]
    fn channels_route_only_when_enabled() {
        let mut e = Etm::new(EtmLayout::C6);
        wire(&mut e, 0, 48, 18);
        let (tasks, n) = e.take_tasks(48);
        assert_eq!((n, tasks[0]), (1, 18));
        assert_eq!(e.take_tasks(49).1, 0);
        e.write(0x08, 1);
        assert_eq!(e.take_tasks(48).1, 0, "disabled channel is a no-op");
        e.write(0x04, 1);
        assert_eq!(e.take_tasks(48).1, 1);
        assert_eq!(e.read(0x00), 1);
        e.write(0x00, 0);
        assert_eq!(e.read(0x00), 0);
        wire(&mut e, 40, 48, 18);
        assert_eq!(e.read(0x0c), 1 << 8);
        assert_eq!(e.take_tasks(48).1, 1);
    }

    #[test]
    fn ids_read_back_and_date_defaults_match_headers() {
        let mut c6 = Etm::new(EtmLayout::C6);
        c6.write(0x18 + 8 * 49, 50);
        c6.write(0x18 + 8 * 49 + 4, 165);
        assert_eq!((c6.read(0x18 + 8 * 49), c6.read(0x1a4)), (50, 165));
        assert_eq!(c6.read(0x1ac), 35_664_018);
        let mut p4 = Etm::new(EtmLayout::P4);
        assert_eq!(p4.read(0x224), 36_712_497);
    }

    #[test]
    fn p4_status_registers_track_and_clear() {
        let mut e = Etm::new(EtmLayout::P4);
        wire(&mut e, 1, 53, 93);
        let _ = e.take_tasks(53);
        assert_eq!(e.read(0x1b0) & (1 << 21), 1 << 21, "evt 53 in EVT_ST1");
        assert_eq!(e.read(0x1f8) & (1 << 29), 1 << 29, "task 93 in TASK_ST2");
        e.write(0x1b4, 1 << 21);
        assert_eq!(e.read(0x1b0), 0);
        e.write(0x1fc, 1 << 29);
        assert_eq!(e.read(0x1f8), 0);
    }

    #[test]
    fn decode_c6_and_p4_timers_differ_as_in_headers() {
        let c6 = Etm::new(EtmLayout::C6);
        assert_eq!(c6.decode_event(48), Some(EtmEvent::GptimerAlarm { group: 0, timer: 0 }));
        assert_eq!(c6.decode_event(49), Some(EtmEvent::GptimerAlarm { group: 1, timer: 0 }));
        assert_eq!(c6.decode_event(53), None);
        assert_eq!(c6.decode_task(88), Some(EtmTask::GptimerStart { group: 0, timer: 0 }));
        assert_eq!(c6.decode_task(97), Some(EtmTask::GptimerCapture { group: 1, timer: 0 }));
        assert_eq!(c6.decode_task(159), Some(EtmTask::GdmaInStart(0)));
        assert_eq!(c6.decode_task(124), Some(EtmTask::AdcSample(0)));
        let p4 = Etm::new(EtmLayout::P4);
        assert_eq!(p4.decode_event(54), Some(EtmEvent::GptimerAlarm { group: 0, timer: 1 }));
        assert_eq!(p4.decode_event(56), Some(EtmEvent::GptimerAlarm { group: 1, timer: 1 }));
        assert_eq!(p4.decode_task(93), Some(EtmTask::GptimerStart { group: 0, timer: 0 }));
        assert_eq!(p4.decode_task(112), Some(EtmTask::GptimerCapture { group: 1, timer: 1 }));
        assert_eq!(p4.decode_task(157), None, "P4 ADC tasks have no ADC model here");
        assert_eq!(p4.decode_event(25), None);
        assert_eq!(p4.decode_event(63), Some(EtmEvent::McpwmTez { group: 0, timer: 0 }));
        assert_eq!(p4.decode_event(99), Some(EtmEvent::McpwmTez { group: 1, timer: 0 }));
    }

    #[test]
    fn unmodelled_channel_warns_once_and_rearms_on_disable() {
        let mut e = Etm::new(EtmLayout::C6);
        wire(&mut e, 3, 25, 17);
        assert_eq!(e.warned >> 3 & 1, 1);
        e.write(0x08, 1 << 3);
        assert_eq!(e.warned >> 3 & 1, 0);
        e.write(0x04, 1 << 3);
        assert_eq!(e.warned >> 3 & 1, 1);
        let mut ok = Etm::new(EtmLayout::C6);
        wire(&mut ok, 3, 48, 17);
        assert_eq!(ok.warned, 0, "modelled channel stays quiet");
    }
}
