import { useEffect, useSyncExternalStore } from 'react'

// The way back from a page opened from another (a disk, a filesystem): to where it was opened from,
// as the browser's back button does, so the list it came from is as it was left. A page opened from a link or a
// bookmark has nothing of this app before it: then back is to its parent.

// Each history entry of the app is numbered in its state: the first one 0, each one opened from it one more. An entry
// with a number above 0 has one of the app before it.
function numberOf(state: unknown): number | null {
  return typeof state === 'object' &&
    state !== null &&
    'spindle' in state &&
    typeof state.spindle === 'number'
    ? state.spindle
    : null
}

let current = numberOf(window.history.state) ?? 0
if (numberOf(window.history.state) === null) window.history.replaceState({ spindle: 0 }, '')
window.addEventListener('hashchange', () => {
  const n = numberOf(window.history.state)
  if (n === null) {
    // A new entry (a link followed): one after the one it was opened from.
    current += 1
    window.history.replaceState({ spindle: current }, '')
  } else {
    current = n
  }
})

/** Back to the page before this one in this app, or to `parent` when there is none. */
export function goBack(parent: string): void {
  if (current > 0) window.history.back()
  else window.location.replace(parent)
}

/** The page shown in the phone's top bar in place of the app's name: its name, and where back leads without
 * history. `null`: a screen of the tab bar, with no way back. */
export interface PageHeader {
  title: string
  parent: string
}

let header: PageHeader | null = null
const listeners = new Set<() => void>()

function subscribe(listener: () => void): () => void {
  listeners.add(listener)
  return () => {
    listeners.delete(listener)
  }
}

export function usePageHeaderShown(): PageHeader | null {
  return useSyncExternalStore(subscribe, () => header)
}

/** Shows this page's name and the way back in the phone's top bar while it is mounted. */
export function usePageHeader(title: string | null, parent: string): void {
  useEffect(() => {
    if (title === null) return undefined
    const mine = { title, parent }
    header = mine
    for (const l of listeners) l()
    return () => {
      if (header === mine) {
        header = null
        for (const l of listeners) l()
      }
    }
  }, [title, parent])
}
