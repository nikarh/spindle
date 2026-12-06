import { useSyncExternalStore } from 'react'

import { oneOf } from './oneOf'

// A minimal hash router: the agent serves one page, and the hash survives reverse proxies and path prefixes.

export type Screen = 'overview' | 'disk' | 'filesystem' | 'schedule' | 'events'

export interface Route {
  screen: Screen
  params: URLSearchParams
}

const SCREENS: readonly Screen[] = ['overview', 'disk', 'filesystem', 'schedule', 'events']

function parse(hash: string): Route {
  const [path = '', query = ''] = hash.replace(/^#\/?/u, '').split('?', 2)
  const screen = oneOf(SCREENS, path) ? path : 'overview'
  return { screen, params: new URLSearchParams(query) }
}

let current = parse(window.location.hash)
let currentHash = window.location.hash

function subscribe(listener: () => void): () => void {
  window.addEventListener('hashchange', listener)
  return () => {
    window.removeEventListener('hashchange', listener)
  }
}

function snapshot(): Route {
  if (window.location.hash !== currentHash) {
    const previous = current
    currentHash = window.location.hash
    current = parse(currentHash)
    // Another page (not another filter of the same one): back to its top.
    if (
      previous.screen !== current.screen ||
      previous.params.get('id') !== current.params.get('id')
    ) {
      window.scrollTo({ top: 0 })
    }
  }
  return current
}

export function useRoute(): Route {
  return useSyncExternalStore(subscribe, snapshot)
}

export function href(screen: Screen, params?: Record<string, string>): string {
  const query = params ? new URLSearchParams(params).toString() : ''
  return `#/${screen}${query ? `?${query}` : ''}`
}

/** The page of a disk. */
export function diskHref(id: number): string {
  return href('disk', { id: String(id) })
}

/** The page of a filesystem. */
export function filesystemHref(id: number): string {
  return href('filesystem', { id: String(id) })
}

/** Navigates; `replace` keeps the history entry, e.g. for every keystroke of a search. */
export function navigate(screen: Screen, params?: Record<string, string>, replace = false): void {
  const target = href(screen, params)
  if (replace) {
    window.history.replaceState(null, '', target)
    window.dispatchEvent(new HashChangeEvent('hashchange'))
  } else {
    window.location.hash = target
  }
}
