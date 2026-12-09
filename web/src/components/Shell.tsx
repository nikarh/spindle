import { IconArrowLeft, IconCalendarTime, IconGauge, IconTimeline } from '@tabler/icons-react'
import type { ReactNode } from 'react'

import { useConnection, useOverview } from '../api/hooks'
import { goBack, usePageHeaderShown } from '../lib/back'
import { href, type Screen } from '../lib/router'
import { useTabBarAutoHide } from '../lib/useTabBarAutoHide'
import { AgentBanner, ConnectionBanner } from './ConnectionBanner'
import classes from './Shell.module.css'
import { Version } from './Version'

interface Tab {
  screen: Screen
  label: string
  icon: typeof IconGauge
  /** Shown in the phone's tab bar (five fit). */
  phone: boolean
}

const TABS: Tab[] = [
  { screen: 'overview', label: 'Overview', icon: IconGauge, phone: true },
  { screen: 'schedule', label: 'Schedule', icon: IconCalendarTime, phone: true },
  { screen: 'events', label: 'Events', icon: IconTimeline, phone: true },
]

export function Logo() {
  return (
    <svg viewBox="0 0 32 32" width="18" height="18" aria-hidden="true">
      <circle cx="16" cy="16" r="11" fill="none" stroke="currentColor" strokeWidth="3" />
      <circle cx="16" cy="16" r="3" fill="currentColor" />
      <path d="M16 16 L25 9" stroke="currentColor" strokeWidth="2.6" strokeLinecap="round" />
    </svg>
  )
}

/** The screen a tab stands for: a disk's or a filesystem's page is under the overview. */
function tabOf(screen: Screen): Screen {
  return screen === 'disk' || screen === 'filesystem' ? 'overview' : screen
}

export function Shell({ screen, children }: { screen: Screen; children: ReactNode }) {
  const connection = useConnection()
  const overview = useOverview()
  const tab = tabOf(screen)
  const tabBarHidden = useTabBarAutoHide(screen)
  const page = usePageHeaderShown()
  // Not connected for a while: say so, and that what's shown isn't live. Until then it's only connecting (again).
  const offline = connection.state !== 'open' && connection.down
  let dot: 'open' | 'connecting' | 'closed' = 'open'
  let status = 'Live'
  if (offline) {
    dot = 'closed'
    status = 'Offline'
  } else if (connection.state !== 'open') {
    dot = 'connecting'
    status = 'Connecting…'
  }
  return (
    <>
      <header className={classes.header}>
        <div className={classes.headerInner} data-page={page === null ? undefined : true}>
          {/* On a phone, a page opened from another shows the way back and its name in place of the app's. */}
          {page !== null && (
            <div className={classes.page}>
              <button
                type="button"
                className={classes.back}
                aria-label="Back"
                onClick={() => {
                  goBack(page.parent)
                }}
              >
                <IconArrowLeft size={20} />
              </button>
              <h1 className={classes.pageTitle}>{page.title}</h1>
            </div>
          )}
          <a className={classes.brand} href={href('overview')}>
            <span className={classes.brandMark}>
              <Logo />
            </span>
            Spindle
          </a>
          <nav className={classes.nav} aria-label="Main">
            {TABS.map(({ screen: s, label, icon: Icon }) => (
              <a
                key={s}
                className={classes.navLink}
                href={href(s)}
                aria-current={s === tab ? 'page' : undefined}
              >
                <Icon size={16} stroke={1.8} />
                {label}
              </a>
            ))}
          </nav>
          <div className={classes.spacer} />
          {overview.data !== undefined && (
            <Version server={overview.data.version} agent={overview.data.agent} />
          )}
          {/* A dot, its colour the connection's state; it pulses each time the server pushes an update. The
              remount (key) restarts the pulse. */}
          <div className={classes.connection} role="status" title={status} aria-label={status}>
            <span
              key={connection.received}
              className={classes.dot}
              data-state={dot}
              data-pulse={connection.received > 0 || undefined}
            />
          </div>
        </div>
      </header>
      <main className={classes.main}>
        {offline && <ConnectionBanner connection={connection} />}
        {!offline && overview.data !== undefined && <AgentBanner agent={overview.data.agent} />}
        <div className={classes.content} data-stale={offline || undefined}>
          {children}
        </div>
      </main>
      <nav className={classes.tabbar} aria-label="Main" data-hidden={tabBarHidden}>
        {TABS.filter((t) => t.phone).map(({ screen: s, label, icon: Icon }) => (
          <a
            key={s}
            className={classes.tab}
            href={href(s)}
            aria-current={s === tab ? 'page' : undefined}
          >
            <Icon size={22} stroke={1.7} />
            {label}
          </a>
        ))}
      </nav>
    </>
  )
}
