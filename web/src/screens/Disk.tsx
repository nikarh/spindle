import { Button, Modal, SegmentedControl, Select, Textarea } from '@mantine/core'
import {
  IconCheck,
  IconCircleCheck,
  IconHelpCircle,
  IconPlayerPlay,
  IconPlayerStop,
  IconX,
} from '@tabler/icons-react'
import { useRef, useState, type ReactNode } from 'react'

import type { Attribute, DeviceDetail, SelfTest } from '../api/generated/api'
import { useAction, useDevice, useHistory, useOverview } from '../api/hooks'
import { ConfirmButton } from '../components/Confirm'
import { Findings, LevelBadge } from '../components/Status'
import { StepChart } from '../components/StepChart'
import {
  ByWidth,
  Empty,
  Facts,
  Failed,
  Loading,
  Row,
  RowLine,
  Rows,
  Section,
  Table,
  type Tone,
} from '../components/ui'
import { attributeNote } from '../lib/backblaze'
import { bytes, count, date, dateTime, hours, percent, progress, relative } from '../lib/format'
import { filesystemHref } from '../lib/router'
import { useNow } from '../lib/useNow'
import { taskLabel } from '../lib/tasks'
import { capitalize, overlap } from '../lib/jobs'
import { AttributeList } from './AttributeList'
import { BackblazeInfo, BackblazePanel } from './Backblaze'
import { EventList } from './Events'
import { cx } from '../lib/cx'
import classes from './screens.module.css'

const RANGES = [
  { label: 'All', value: 'all' },
  { label: '1 year', value: '365' },
  { label: '90 days', value: '90' },
  { label: '30 days', value: '30' },
]

/** The attribute charted first: what a finding is about, else the first one that changed. */
function defaultKey(detail: DeviceDetail): string | null {
  const attributes = new Map(detail.attributes.map((a) => [a.key, a]))
  const rank = { failing: 3, warning: 2, notice: 1, ok: 0 }
  const rise = (key: string) => {
    const a = attributes.get(key)
    return a?.current != null && a.baseline !== null ? a.current - a.baseline : 0
  }
  // The most serious finding about a value; of equals, the one that rose most.
  const finding = detail.device.findings
    .filter((f) => f.key !== null && attributes.has(f.key))
    .toSorted((a, b) => rank[b.level] - rank[a.level] || rise(b.key ?? '') - rise(a.key ?? ''))[0]
  if (finding?.key != null) return finding.key
  const changed = detail.attributes.find((a) => a.changes > 1 && a.kind !== 'info')
  return (changed ?? detail.attributes[0])?.key ?? null
}

/** The number compared with the baseline (the raw value, decoded where the vendor packs it). */
function shown(a: Attribute): string {
  if (a.current !== null) return count(a.current)
  return a.rawString ?? '—'
}

function Chart({
  detail,
  picked,
  setPicked,
}: {
  detail: DeviceDetail
  picked: string | null
  setPicked: (key: string) => void
}) {
  const [range, setRange] = useState('all')
  const now = useNow(60_000)
  const key = picked ?? defaultKey(detail)
  const attribute = detail.attributes.find((a) => a.key === key)
  const history = useHistory(detail.device.id, key === null ? [] : [key])
  const series = history.data?.find((s) => s.key === key)
  const from = range === 'all' ? null : Math.floor(now / 1000) - Number(range) * 86400
  const normalized = attribute?.display === 'normalized'
  return (
    <div className={cx('panel', classes.block)}>
      <div className={classes.chartHead}>
        <Select
          aria-label="Value to chart"
          searchable
          value={key}
          onChange={(v) => {
            if (v !== null) setPicked(v)
          }}
          data={detail.attributes.map((a) => ({
            value: a.key,
            label: `${a.name}${a.changes > 1 ? ` (${String(a.changes)} changes)` : ''}`,
          }))}
        />
        <SegmentedControl size="xs" data={RANGES} value={range} onChange={setRange} />
      </div>
      {history.error && <Failed error={history.error} />}
      {series === undefined ? (
        <Loading />
      ) : (
        <StepChart
          series={series}
          normalized={normalized}
          unit={attribute?.unit ?? null}
          from={from}
          baseline={normalized ? null : (attribute?.baseline ?? null)}
        />
      )}
      {attribute !== undefined && (
        <div className={classes.chartNote}>
          {attribute.description}
          {normalized && ' Charted: the normalized value (the raw one is vendor-specific).'}
          {attribute.failureRate !== null &&
            ` Disks with this value fail at ${percent(attribute.failureRate)} a year (Backblaze).`}
        </div>
      )}
      {attribute !== undefined &&
        detail.backblaze !== null &&
        attributeNote(detail, attribute) !== null && (
          <div className={classes.chartNote}>{attributeNote(detail, attribute)?.long}</div>
        )}
    </div>
  )
}

function Attributes({
  detail,
  now,
  selected,
  onPick,
}: {
  detail: DeviceDetail
  now: number
  selected: string | null
  onPick: (key: string) => void
}) {
  return (
    <Table>
      <thead>
        <tr>
          <th>Attribute</th>
          <th data-num>Now</th>
          <th data-num>Baseline</th>
          <th>Last change</th>
          <th data-num>Value</th>
          <th data-num>Worst</th>
          <th data-num>Threshold</th>
          <th>Raw</th>
          {detail.backblaze !== null && (
            <th data-num title="Backblaze: how often drives with such a value failed, a year">
              Backblaze
            </th>
          )}
        </tr>
      </thead>
      <tbody>
        {detail.attributes.map((a) => {
          const rose = a.roseAt !== null
          return (
            <tr key={a.key} data-selected={a.key === selected || undefined}>
              <td className={classes.attrName}>
                <button
                  type="button"
                  title="Chart it"
                  onClick={() => {
                    onPick(a.key)
                  }}
                >
                  {a.name}
                </button>
                <span className={cx(classes.attrKey, 'mono')}>{a.key}</span>
              </td>
              <td data-num className={rose ? classes.rose : undefined}>
                {shown(a)}
                {a.unit !== null && a.current !== null && ` ${a.unit}`}
              </td>
              <td data-num>{a.baseline === null ? '—' : count(a.baseline)}</td>
              <td>{a.changedAt === null ? '—' : relative(a.changedAt, now)}</td>
              <td data-num>{a.value ?? '—'}</td>
              <td data-num>{a.worst ?? '—'}</td>
              <td data-num>
                {a.thresh ?? '—'}
                {a.whenFailed !== null && ` (failed ${a.whenFailed})`}
              </td>
              <td className={cx(classes.attrRaw, 'mono')}>
                {a.rawString ?? (a.raw === null ? '—' : String(a.raw))}
              </td>
              {detail.backblaze !== null && (
                <td data-num title={attributeNote(detail, a)?.long}>
                  {attributeNote(detail, a)?.short ?? '—'}
                </td>
              )}
            </tr>
          )
        })}
      </tbody>
    </Table>
  )
}

function testStatus(t: SelfTest): string {
  if (t.status === 'running')
    return t.remaining === null ? 'running' : `running, ${String(t.remaining)}% left`
  return t.status
}

const TEST_STATUSES: Record<string, { icon: typeof IconX; tone: Tone }> = {
  running: { icon: IconPlayerPlay, tone: 'accent' },
  passed: { icon: IconCircleCheck, tone: 'ok' },
  failed: { icon: IconX, tone: 'failing' },
  aborted: { icon: IconPlayerStop, tone: 'muted' },
  interrupted: { icon: IconPlayerStop, tone: 'warning' },
}

function testMessage(t: SelfTest): string {
  const sectors =
    t.firstLba !== null && t.lastLba !== null
      ? `Sectors ${t.firstLba.toLocaleString()}–${t.lastLba.toLocaleString()}${t.message === '' ? '' : ': '}`
      : ''
  const lba = t.failingLba === null ? '' : ` (LBA ${String(t.failingLba)})`
  return `${sectors}${t.message}${lba}`
}

/** A self-test on a phone: which and how it went on the top line, when and who started it under them, then what
 * the disk said. */
function TestRow({ t }: { t: SelfTest }) {
  const { icon: Icon, tone } = TEST_STATUSES[t.status] ?? { icon: IconHelpCircle, tone: 'muted' }
  // A passed test's message says what its status does; a slice's sectors are still worth saying.
  const message = t.status === 'passed' && t.firstLba === null ? '' : testMessage(t)
  return (
    <Row
      icon={<Icon size={16} stroke={2} aria-hidden />}
      tone={tone}
      marked={t.status === 'failed'}
      title={taskLabel(t.kind)}
      value={testStatus(t)}
    >
      <RowLine>
        {t.approximate ? `≈ ${date(t.startedAt)}` : dateTime(t.startedAt)} · by{' '}
        {t.origin === 'drive' ? 'disk’s log' : t.origin}
      </RowLine>
      {message !== '' && (
        <RowLine tone={t.status === 'failed' ? 'failing' : undefined}>{message}</RowLine>
      )}
    </Row>
  )
}

function Tests({ tests }: { tests: SelfTest[] }) {
  if (tests.length === 0) return <Empty>No self-tests yet.</Empty>
  return (
    <Table
      phone={
        <Rows>
          {tests.map((t) => (
            <TestRow key={t.id} t={t} />
          ))}
        </Rows>
      }
    >
      <thead>
        <tr>
          <th>Test</th>
          <th>Started</th>
          <th>Result</th>
          <th>By</th>
          <th>Message</th>
        </tr>
      </thead>
      <tbody>
        {tests.map((t) => (
          <tr key={t.id}>
            <td>{taskLabel(t.kind)}</td>
            <td>{t.approximate ? `≈ ${date(t.startedAt)}` : dateTime(t.startedAt)}</td>
            <td>{testStatus(t)}</td>
            <td>{t.origin === 'drive' ? 'disk’s log' : t.origin}</td>
            <td data-wrap>{testMessage(t)}</td>
          </tr>
        ))}
      </tbody>
    </Table>
  )
}

function Acknowledge({ detail, onClose }: { detail: DeviceDetail; onClose: () => void }) {
  const [note, setNote] = useState('')
  const ack = useAction('device.acknowledge', 'Acknowledged')
  return (
    <Modal
      opened
      onClose={onClose}
      title={`Acknowledge ${detail.device.name}`}
      removeScrollProps={{ removeScrollBar: false }}
    >
      <div className={classes.prose}>
        <p>
          The values the disk has now become its baseline. It is flagged again only when a counter
          rises from here, a test fails or the disk says it is failing.
        </p>
      </div>
      <Textarea
        mt="sm"
        label="Note"
        placeholder="Replaced the SATA cable"
        autosize
        minRows={2}
        value={note}
        onChange={(e) => {
          setNote(e.currentTarget.value)
        }}
      />
      <div className={classes.actions} style={{ justifyContent: 'flex-end' }}>
        <Button variant="default" onClick={onClose}>
          Cancel
        </Button>
        <Button
          color="oxide"
          autoContrast
          loading={ack.isPending}
          onClick={() => {
            ack.mutate({ id: detail.device.id, note }, { onSuccess: onClose })
          }}
        >
          Acknowledge
        </Button>
      </div>
    </Modal>
  )
}

function Actions({ detail }: { detail: DeviceDetail }) {
  const [acknowledging, setAcknowledging] = useState(false)
  const test = useAction('device.test', 'Self-test started')
  const resumePass = useAction('device.passResume', 'Long pass goes on')
  const abort = useAction('device.testAbort', 'Self-test stopped')
  const forget = useAction('device.forget', 'Forgotten')
  const overview = useOverview()
  const d = detail.device
  const present = d.state !== 'missing'
  // A long test doesn't start on a disk a scrub reads.
  const blocked = d.test === null ? overlap(overview.data?.jobs, [d.id]) : null
  const running = overview.data?.jobs.find(
    (j) => j.deviceId === d.id && j.kind !== 'scrub' && j.kind !== 'pass',
  )
  // A long pass between its slices: it can go on now, from where it got to.
  const pass = overview.data?.jobs.find((j) => j.deviceId === d.id && j.kind === 'pass')
  return (
    <>
      <div className={classes.actions}>
        {d.acknowledgeable && (
          <Button
            size="xs"
            variant="light"
            color="oxide"
            leftSection={<IconCheck size={14} />}
            onClick={() => {
              setAcknowledging(true)
            }}
          >
            Acknowledge
          </Button>
        )}
        {d.test === null && pass !== undefined && (
          <Button
            size="xs"
            variant="light"
            color="oxide"
            leftSection={<IconPlayerPlay size={14} />}
            disabled={!present || blocked !== null}
            title={
              blocked === null
                ? 'Reads the rest of the disk now, in one self-test that runs past the hours'
                : capitalize(blocked)
            }
            loading={resumePass.isPending}
            onClick={() => {
              resumePass.mutate({ id: d.id })
            }}
          >
            Resume long pass{pass.percent === null ? '' : ` (${progress(pass.percent)} read)`}
          </Button>
        )}
        {d.test === null ? (
          (['short', 'long'] as const).map((kind) => (
            <Button
              key={kind}
              size="xs"
              variant="default"
              leftSection={<IconPlayerPlay size={14} />}
              disabled={!present || (kind === 'long' && blocked !== null)}
              title={kind === 'long' && blocked !== null ? capitalize(blocked) : undefined}
              loading={test.isPending && test.variables.kind === kind}
              onClick={() => {
                test.mutate({ id: d.id, kind })
              }}
            >
              {kind === 'short' ? 'Short test' : 'Long test'}
              {kind === 'short' &&
                detail.shortMinutes !== null &&
                ` (${String(detail.shortMinutes)} min)`}
              {kind === 'long' &&
                detail.longMinutes !== null &&
                ` (${hours(Math.round(detail.longMinutes / 60))})`}
            </Button>
          ))
        ) : (
          <ConfirmButton
            size="xs"
            variant="default"
            leftSection={<IconPlayerStop size={14} />}
            loading={abort.isPending}
            label="Stop test"
            title={`Stop the ${taskLabel(d.test.kind).toLowerCase()} on ${d.name}?`}
            confirm="Stop the test"
            onConfirm={() => {
              abort.mutate({ id: d.id })
            }}
          >
            <p>
              {d.test.kind === 'long'
                ? `A long self-test can’t go on where it stopped: the next one reads the disk from the start${running?.percent == null || running.percent === 0 ? '' : `, and the ${progress(running.percent)} read so far is lost`}.`
                : d.test.kind === 'selective'
                  ? 'The long pass keeps what it has read: the next slice starts where this one got to.'
                  : 'It is recorded as aborted.'}
            </p>
          </ConfirmButton>
        )}
        {!present && (
          <Button
            size="xs"
            variant="default"
            color="red"
            loading={forget.isPending}
            onClick={() => {
              forget.mutate({ id: d.id })
            }}
          >
            Forget
          </Button>
        )}
        {acknowledging && (
          <Acknowledge
            detail={detail}
            onClose={() => {
              setAcknowledging(false)
            }}
          />
        )}
      </div>
      {blocked !== null && (
        <div className={classes.blockedLine}>Long test can&rsquo;t start now: {blocked}</div>
      )}
    </>
  )
}

export function Disk({ id }: { id: number }) {
  const device = useDevice(id)
  const now = useNow(60_000)
  const [picked, setPicked] = useState<string | null>(null)
  const chartRef = useRef<HTMLDivElement>(null)
  if (device.error) return <Failed error={device.error} />
  if (device.data === undefined) return <Loading />
  const detail = device.data
  const d = detail.device
  const pick = (key: string) => {
    setPicked(key)
    chartRef.current?.scrollIntoView({ behavior: 'smooth', block: 'start' })
  }
  const facts: [string, ReactNode][] = [
    ['Capacity', d.capacity > 0 ? bytes(d.capacity) : '—'],
    [
      'Serial',
      <span key="s" className="mono">
        {d.serial}
      </span>,
    ],
    ['Firmware', detail.firmware || '—'],
    [
      'Type',
      d.rotation === 0
        ? 'SSD'
        : d.rotation === null
          ? d.protocol.toUpperCase()
          : `${String(d.rotation)} rpm`,
    ],
    [
      'Powered on',
      d.powerOnHours === null ? '—' : `${hours(d.powerOnHours)} (${count(d.powerOnHours)} h)`,
    ],
    ['Temperature', d.temperature === null ? '—' : `${String(d.temperature)} °C`],
    ['Read', d.lastRead === null ? 'never' : relative(d.lastRead, now)],
    [
      'Baseline',
      d.acknowledged === null
        ? `first reading, ${date(d.firstSeen)}`
        : `acknowledged ${date(d.acknowledged.ts)}${d.acknowledged.note ? `: ${d.acknowledged.note}` : ''}`,
    ],
  ]
  if (d.filesystems.length > 0)
    facts.push([
      'Btrfs',
      <span key="fs">
        {d.filesystems.map((f, i) => (
          <span key={f.id}>
            {i > 0 && ', '}
            <a className="plain" href={filesystemHref(f.id)}>
              {f.label}
            </a>
          </span>
        ))}
      </span>,
    ])
  return (
    <>
      <div className={classes.head}>
        <div className={classes.headTitle}>
          <h1 className="mono">{d.name}</h1>
          <span className={classes.headSub}>
            {d.model}
            {d.family !== '' && d.family !== d.model && ` · ${d.family}`}
          </span>
        </div>
        <LevelBadge level={d.level} />
      </div>
      <Actions detail={detail} />
      {d.findings.length > 0 && (
        <Section title="Findings">
          <div className="panel">
            <Findings findings={d.findings} />
          </div>
        </Section>
      )}
      <div ref={chartRef}>
        <Section title="History">
          <Chart detail={detail} picked={picked} setPicked={setPicked} />
        </Section>
      </div>
      <Section title="Attributes">
        <ByWidth
          wide={
            <Attributes
              detail={detail}
              now={now}
              selected={picked ?? defaultKey(detail)}
              onPick={pick}
            />
          }
          phone={<AttributeList detail={detail} now={now} onPick={pick} />}
        />
      </Section>
      <Section title="Disk">
        <div className={cx('panel', classes.block)}>
          <Facts items={facts} />
        </div>
      </Section>
      {detail.backblaze !== null && (
        <Section
          title={
            <>
              Backblaze
              <BackblazeInfo source={detail.backblaze.source} />
            </>
          }
        >
          <BackblazePanel detail={detail} />
        </Section>
      )}
      <Section title="Self-tests">
        <Tests tests={detail.tests} />
      </Section>
      <Section title="Events">
        <EventList params={{ deviceId: d.id }} showSubject={false} />
      </Section>
    </>
  )
}
