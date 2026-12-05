// Starting a self-test from a disk's page: one menu with every test the disk runs, a line each in SMART's terms, and
// the full explanation behind an ⓘ.

import { Button, Menu } from '@mantine/core'
import { IconChevronDown, IconPlayerPlay } from '@tabler/icons-react'

import type { DeviceDetail, Job } from '../api/generated/api'
import { useAction } from '../api/hooks'
import { Info } from '../components/Info'
import { hours, progress } from '../lib/format'
import { capitalize } from '../lib/jobs'
import classes from './screens.module.css'

/** What `device.test` takes. */
type Kind = 'short' | 'segments' | 'long' | 'conveyance'

interface Test {
  kind: Kind
  name: string
  time: string
  line: string
  /** Reads the whole disk: held back while a long job runs on it. */
  long: boolean
}

function minutes(m: number | null): string {
  if (m === null) return ''
  return m < 120 ? `${String(m)} min` : hours(Math.round(m / 60))
}

/** The tests a disk runs, in the menu's order. `pass`: its extended self-test in segments under way, if one is. */
function testsOf(detail: DeviceDetail, pass: Job | undefined): Test[] {
  const long = minutes(detail.longMinutes)
  const tests: Test[] = [
    {
      kind: 'short',
      name: 'Short',
      time: minutes(detail.shortMinutes),
      line: 'SMART short self-test: a quick check and a sample read',
      long: false,
    },
  ]
  if (detail.selective)
    tests.push({
      kind: 'segments',
      name: pass === undefined ? 'Extended, in segments' : 'Resume extended, in segments',
      time: pass?.percent == null ? long : `${progress(pass.percent)} read`,
      line: 'SMART selective self-tests by segment: exact progress, pausable',
      long: true,
    })
  tests.push({
    kind: 'long',
    name: 'Extended, one run',
    time: long,
    line: 'SMART extended self-test in one run: 10% steps, a stop restarts it',
    long: true,
  })
  if (detail.conveyance)
    tests.push({
      kind: 'conveyance',
      name: 'Conveyance',
      time: minutes(detail.conveyanceMinutes),
      line: 'SMART conveyance self-test: damage from transport',
      long: false,
    })
  return tests
}

function About({ detail }: { detail: DeviceDetail }) {
  return (
    <>
      <p>
        <b>Short</b> runs the SMART <i>short self-test</i>: the disk checks its electronics and
        mechanics and reads a sample of its surface. A minute or two. The schedule runs it.
      </p>
      {detail.selective && (
        <p>
          <b>Extended, in segments</b> reads every sector with SMART <i>selective self-tests</i>:
          one segment (a range of sectors) after another, with Spindle keeping where it got to. The
          disk reports the sector it reads, so progress is exact; it can be paused at any time and
          resumes from there. Started here, it reads to the end now; the schedule runs it a segment
          a day in its hours. The default for a full read.
        </p>
      )}
      <p>
        <b>Extended, one run</b> runs the SMART <i>extended self-test</i> (smartctl calls it
        “long”): the disk reads every sector in one go, on its own. It reports progress only in
        steps of 10% (Spindle estimates between them), and a stop or a reboot starts it over.
        {detail.selective && ' It counts for the schedule like the segmented one.'}
      </p>
      {detail.conveyance && (
        <p>
          <b>Conveyance</b> runs the SMART <i>conveyance self-test</i>: a few minutes of checks for
          damage from transport, for a new or moved disk. Never scheduled.
        </p>
      )}
      <p>
        The disk’s log calls them all “offline”: the disk runs them by itself and goes on serving
        reads and writes meanwhile. Started here, a test runs at once, whatever the hours.
      </p>
    </>
  )
}

/** The Self-test menu. `blocked`: why a test that reads the whole disk can't start now. */
export function SelfTestMenu({
  detail,
  pass,
  present,
  blocked,
}: {
  detail: DeviceDetail
  pass: Job | undefined
  present: boolean
  blocked: string | null
}) {
  const test = useAction('device.test', 'Self-test started')
  return (
    <span className={classes.testMenu}>
      <Menu position="bottom-start" shadow="md" width="min(440px, calc(100vw - 24px))">
        <Menu.Target>
          <Button
            size="xs"
            variant="default"
            leftSection={<IconPlayerPlay size={14} />}
            rightSection={<IconChevronDown size={14} />}
            disabled={!present}
            loading={test.isPending}
          >
            Self-test
          </Button>
        </Menu.Target>
        <Menu.Dropdown>
          {testsOf(detail, pass).map((t) => {
            const held = t.long ? blocked : null
            return (
              <Menu.Item
                key={t.kind}
                disabled={held !== null}
                title={held === null ? undefined : capitalize(held)}
                onClick={() => {
                  test.mutate({ id: detail.device.id, kind: t.kind })
                }}
              >
                <span className={classes.testItem}>
                  <b>{t.name}</b>
                  <span className={classes.testTime}>{t.time}</span>
                  <span className={classes.testLine}>{t.line}</span>
                </span>
              </Menu.Item>
            )
          })}
        </Menu.Dropdown>
      </Menu>
      <Info label="About self-tests" width={360}>
        <About detail={detail} />
      </Info>
    </span>
  )
}
