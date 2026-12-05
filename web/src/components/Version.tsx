// The header's version: the release, or the commit of a build of main. When the agent runs another version than the
// server, it turns amber with a ⚠, and its popover says which to update.

import { IconAlertTriangle } from '@tabler/icons-react'

import type { AgentStatus } from '../api/generated/api'
import { cx } from '../lib/cx'
import { older, shortVersion } from '../lib/version'
import { Info } from './Info'
import classes from './Shell.module.css'

export function Version({ server, agent }: { server: string; agent: AgentStatus }) {
  const mismatch = agent.version !== null && agent.version !== server
  const stale = agent.version === null ? null : older(server, agent.version)
  return (
    <Info
      label={mismatch ? 'Versions: the agent and the server differ' : 'Versions'}
      width={300}
      className={cx(classes.version)}
      trigger={
        <span className={classes.versionText} data-mismatch={mismatch || undefined}>
          {mismatch && <IconAlertTriangle size={14} stroke={2} aria-hidden />}
          {shortVersion(server)}
        </span>
      }
    >
      <dl className={classes.versions}>
        <dt>Server (container)</dt>
        <dd className="mono">{server}</dd>
        <dt>Agent (host package)</dt>
        <dd className="mono">
          {agent.version ?? (agent.problem === null ? '—' : 'not reachable')}
        </dd>
      </dl>
      {mismatch && (
        <p className={classes.versionWarning}>
          The agent and the server are different builds, and may not understand each other.{' '}
          {stale === 'a' && 'Update the server’s container.'}
          {stale === 'b' && 'Update the agent’s package on the host.'}
          {stale === null && 'Run the same version of both.'}
        </p>
      )}
    </Info>
  )
}
