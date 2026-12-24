export const TIME_PERIOD = ['AM', 'PM'] as const;
type TimePeriodTuple = typeof TIME_PERIOD;
export type TimePeriod = TimePeriodTuple[number];

export type SchedulerEventType = 'ResumeMining' | { Mine: { mining_mode: string } };
export type SchedulerEventTiming = { In: InTime } | { Between: BetweenTime };

export interface TimeParts {
    hour: number;
    minute: number;
    timePeriod: TimePeriod;
}

// Mirrors TimeUnit in src-tauri/src/event_scheduler.rs. Saved scheduler events come back from the
// backend with any variant, so the members the frontend never writes are still real values.
/** @public */
export enum TimeUnit {
    Seconds = 'Seconds',
    Minutes = 'Minutes',
    Hours = 'Hours',
}

export interface InTime {
    time_value: number;
    time_unit: TimeUnit;
}

export interface BetweenTime {
    start_hour: number;
    start_minute: number;
    start_period: TimePeriod;
    end_hour: number;
    end_minute: number;
    end_period: TimePeriod;
}

// Mirrors SchedulerEventState in src-tauri/src/event_scheduler.rs. The backend sets Triggered and
// Completed, so they show up in config even though the frontend never assigns them.
/** @public */
export enum SchedulerEventState {
    Active = 'Active',
    Paused = 'Paused',
    Triggered = 'Triggered',
    Completed = 'Completed',
}

export interface SchedulerEvent {
    id: string;
    event_type: SchedulerEventType;
    timing: SchedulerEventTiming;
    state: SchedulerEventState;
}
