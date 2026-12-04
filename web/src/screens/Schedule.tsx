import {
  IconCircleCheck,
  IconPlayerPause,
  IconPlayerPlay,
  IconPlayerStop,
  IconX,
} from '@tabler/icons-react'

import type { Finding, LastRun, Planned } from '../api/generated/api'
import { useOverview } from '../api/hooks'
import { Info } from '../components/Info'
import { Findings } from '../components/Status'
import { Failed, Loading, Section, Table } from '../components/ui'
import { dateTime, hoursWindow, relative, span } from '../lib/format'
import { diskHref, filesystemHref } from '../lib/router'
import { useNow } from '../lib/useNow'
import { plannedWhen, taskLabel } from '../lib/tasks'
import { RunningNow } from './Running'
import classes from './screens.module.css'

const OUTCOMES = {
  running: { icon: IconPlayerPlay, word: 'running' },
  paused: { icon: IconPlayerPause, word: 'paused' },
  passed: { icon: IconCircleCheck, word: 'done' },
  failed: { icon: IconX, word: 'failed' },
  stopped: { icon: IconPlayerStop, word: 'stopped' },
} as const

function outcomeWord(run: LastRun): string {
  if (!run.started) return 'didn’t start'
  return OUTCOMES[run.outcome].word
}

/** How a task's latest run went: an icon and a word, never color alone; what it said behind a tap. */
function LastRunCell({ run, now }: { run: LastRun | null; now: number }) {
  if (run === null) return <span className={classes.dim}>never</span>
  const { icon: Icon } = OUTCOMES[run.outcome]
  const at = run.outcome === 'running' ? run.at : (run.finishedAt ?? run.at)
  const content = (
    <span className={classes.outcome} data-outcome={run.outcome}>
      <Icon size={15} stroke={2.2} aria-hidden />
      <span className={classes.outcomeWord}>{outcomeWord(run)}</span>
      <span className={classes.outcomeWhen}>{relative(at, now)}</span>
    </span>
  )
  if (run.message === '') return content
  return (
    <Info label="What happened" trigger={content} width={300}>
      <p>
        <strong>{outcomeWord(run)}</strong>, {dateTime(at)}
      </p>
      <p className="mono">{run.message}</p>
    </Info>
  )
}

function subjectOf(p: Planned, names: Map<number, string>): string {
  return p.deviceId === null ? p.subject : (names.get(p.deviceId) ?? p.subject)
}

/** The tasks whose latest run failed, said first: they are what needs a look. */
function failures(planned: Planned[], names: Map<number, string>): Finding[] {
  return planned.flatMap((p) => {
    const run = p.lastRun
    if (run?.outcome !== 'failed') return []
    const what = `${taskLabel(p.task)} ${p.task === 'scrub' ? 'of' : 'on'} ${subjectOf(p, names)}`
    return [
      {
        level: 'warning',
        key: null,
        title: run.started ? `${what} failed` : `${what} didn’t start`,
        detail: run.message,
        since: run.at,
      } satisfies Finding,
    ]
  })
}

export function Schedule() {
  const overview = useOverview()
  const now = useNow(30_000)
  if (overview.error) return <Failed error={overview.error} />
  if (overview.data === undefined) return <Loading />
  const { schedule, settings, devices, jobs } = overview.data
  const names = new Map(devices.map((d) => [d.id, d.name]))
  const every = (s: number | null) => (s === null ? 'never' : `every ${span(s)}`)
  const planned = schedule.toSorted(
    (a, b) =>
      Number(b.running) - Number(a.running) ||
      Number(b.paused) - Number(a.paused) ||
      a.next - b.next,
  )
  const failed = failures(planned, names)
  return (
    <>
      <RunningNow jobs={jobs} now={now} />
      {failed.length > 0 && (
        <Section title="Last run failed">
          <div className="panel">
            <Findings findings={failed} />
          </div>
        </Section>
      )}
      <Section
        title={
          <>
            Planned
            <Info label="How the schedule runs">
              <p>
                Every disk is read {every(settings.interval)}; a disk that sleeps is not woken for
                it.
              </p>
              <p>
                Scheduled work runs {hoursWindow(settings.hours)} ({settings.timeZone}), unless a
                disk or filesystem has hours of its own. Short self-tests run{' '}
                {every(settings.shortEvery)}. Each disk&apos;s whole surface is read by long
                self-tests {every(settings.longEvery)}: in one test when it fits in the hours, else
                in slices, one a day, until the last sector is read.
              </p>
              <p>
                Btrfs filesystems are scrubbed {every(settings.scrubEvery)}. A scrub still running
                when its hours end is paused, and goes on in the next ones. Only a scrub that read
                everything counts: after one that failed or was canceled, the next is tried again a
                few hours later.
              </p>
              <p>
                The schedule runs one long job at a time: a scrub or a long self-test, never both.
                What you start here runs at once, whatever the hours, unless a scrub or long
                self-test already reads one of the same disks.
              </p>
              <p>
                A rise of an error counter stays a warning for {span(settings.recent)}, then becomes
                a notice.
              </p>
            </Info>
          </>
        }
      >
        <Table>
          <thead>
            <tr>
              <th>Task</th>
              <th>On</th>
              <th>Last run</th>
              <th>Next</th>
              <th>Every</th>
              <th>Hours</th>
            </tr>
          </thead>
          <tbody>
            {planned.map((p) => {
              const subject = subjectOf(p, names)
              let link: string | null = null
              if (p.deviceId !== null) link = diskHref(p.deviceId)
              else if (p.filesystemId !== null) link = filesystemHref(p.filesystemId)
              return (
                <tr
                  key={`${p.task}-${String(p.deviceId)}-${String(p.filesystemId)}`}
                  data-failed={p.lastRun?.outcome === 'failed' || undefined}
                >
                  <td>{taskLabel(p.task)}</td>
                  <td className="mono">
                    {link === null ? (
                      subject
                    ) : (
                      <a className="plain" href={link}>
                        {subject}
                      </a>
                    )}
                  </td>
                  <td>
                    <LastRunCell run={p.lastRun} now={now} />
                  </td>
                  <td className={p.running ? classes.rose : undefined} data-wrap>
                    {plannedWhen(p, now)}
                    {p.note !== null && <div className={classes.dim}>{p.note}</div>}
                  </td>
                  <td>{p.every === null ? 'off' : span(p.every)}</td>
                  <td>{hoursWindow(p.hours)}</td>
                </tr>
              )
            })}
          </tbody>
        </Table>
      </Section>
    </>
  )
}
