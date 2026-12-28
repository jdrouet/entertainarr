export async function call(method: string, path: string, body?: unknown): Promise<Response> {
  const res = await fetch(path, {
    method,
    headers: { 'content-type': 'application/json' },
    body: body === undefined ? undefined : JSON.stringify(body),
  })
  if (res.status === 401) location.assign('/sign-in')
  return res
}

export type Show = {
  tmdb_id: number
  title: string
  first_air_year: number | null
  poster_url: string | null
}

export function isShow(v: unknown): v is Show {
  return (
    typeof v === 'object' &&
    v !== null &&
    'tmdb_id' in v &&
    typeof v.tmdb_id === 'number' &&
    'title' in v &&
    typeof v.title === 'string' &&
    'first_air_year' in v &&
    (v.first_air_year === null || typeof v.first_air_year === 'number') &&
    'poster_url' in v &&
    (v.poster_url === null || typeof v.poster_url === 'string')
  )
}

export function label(s: Show): string {
  return s.first_air_year === null ? s.title : `${s.title} (${String(s.first_air_year)})`
}

export const failed = 'Something went wrong. Try again.'
export const tmdbDown = 'TMDB is not responding. Try again later.'

// The Shows TMDB finds, the text of the alert, or null on the way to sign-in. Never throws.
export async function searchShows(query: string): Promise<Show[] | string | null> {
  try {
    const res = await call('GET', `/api/shows?query=${encodeURIComponent(query)}`)
    const body: unknown = res.ok ? await res.json() : null
    if (Array.isArray(body) && body.every(isShow)) return body
    if (res.status === 401) return null
    if (res.status === 400) return 'Enter a show name.'
    return res.status === 502 ? tmdbDown : failed
  } catch {
    return failed
  }
}

export type Movie = {
  tmdb_id: number
  title: string
  year: number | null
  poster_url: string | null
}

export type Person = {
  tmdb_id: number
  name: string
  known_for: string[]
  profile_url: string | null
}

export function isPerson(v: unknown): v is Person {
  return (
    typeof v === 'object' &&
    v !== null &&
    'tmdb_id' in v &&
    typeof v.tmdb_id === 'number' &&
    'name' in v &&
    typeof v.name === 'string' &&
    'known_for' in v &&
    Array.isArray(v.known_for) &&
    v.known_for.every((t) => typeof t === 'string') &&
    'profile_url' in v &&
    (v.profile_url === null || typeof v.profile_url === 'string')
  )
}

export type Artist = {
  mbid: string
  name: string
  kind: string | null
  country: string | null
  disambiguation: string | null
}

function stringOrNull(v: unknown): boolean {
  return v === null || typeof v === 'string'
}

export function isArtist(v: unknown): v is Artist {
  return (
    typeof v === 'object' &&
    v !== null &&
    'mbid' in v &&
    typeof v.mbid === 'string' &&
    'name' in v &&
    typeof v.name === 'string' &&
    'kind' in v &&
    stringOrNull(v.kind) &&
    'country' in v &&
    stringOrNull(v.country) &&
    'disambiguation' in v &&
    stringOrNull(v.disambiguation)
  )
}

export type Album = {
  mbid: string
  title: string
  year: number | null
  in_library: boolean
  needs_check: boolean
  import_error: string | null
}

export function isAlbum(v: unknown): v is Album {
  return (
    typeof v === 'object' &&
    v !== null &&
    'mbid' in v &&
    typeof v.mbid === 'string' &&
    'title' in v &&
    typeof v.title === 'string' &&
    'year' in v &&
    (v.year === null || typeof v.year === 'number') &&
    'in_library' in v &&
    typeof v.in_library === 'boolean' &&
    'needs_check' in v &&
    typeof v.needs_check === 'boolean' &&
    'import_error' in v &&
    (v.import_error === null || typeof v.import_error === 'string')
  )
}

export type SubscribedPerson = { tmdb_id: number; name: string }

export function isSubscribedPerson(v: unknown): v is SubscribedPerson {
  return (
    typeof v === 'object' &&
    v !== null &&
    'tmdb_id' in v &&
    typeof v.tmdb_id === 'number' &&
    'name' in v &&
    typeof v.name === 'string'
  )
}

export type Download =
  | { state: 'searching' }
  | { state: 'downloading'; progress: number | null }
  | { state: 'not_found' | 'failed'; searched_at: number }
  | { state: 'import_failed'; error: string }

export type MovieRow = Movie & {
  released: boolean
  in_library: boolean
  download: Download | null
  watched: boolean
}

export function isMovie(v: unknown): v is Movie {
  return (
    typeof v === 'object' &&
    v !== null &&
    'tmdb_id' in v &&
    typeof v.tmdb_id === 'number' &&
    'title' in v &&
    typeof v.title === 'string' &&
    'year' in v &&
    (v.year === null || typeof v.year === 'number') &&
    'poster_url' in v &&
    (v.poster_url === null || typeof v.poster_url === 'string')
  )
}

export function isDownload(v: unknown): v is Download {
  if (typeof v !== 'object' || v === null || !('state' in v)) return false
  if (v.state === 'searching') return true
  if (v.state === 'downloading')
    return (
      'progress' in v &&
      (v.progress === null ||
        (Number.isInteger(v.progress) && Number(v.progress) >= 0 && Number(v.progress) <= 100))
    )
  if (v.state === 'import_failed') return 'error' in v && typeof v.error === 'string'
  return (
    (v.state === 'not_found' || v.state === 'failed') &&
    'searched_at' in v &&
    typeof v.searched_at === 'number' &&
    Number.isInteger(v.searched_at) &&
    Number.isFinite(new Date(v.searched_at * 1000).getTime())
  )
}

export function note(d: Download) {
  if (d.state === 'searching') return 'Searching…'
  if (d.state === 'downloading')
    return d.progress === null ? 'Downloading' : `Downloading ${String(d.progress)}%`
  if (d.state === 'import_failed') return `Import failed: ${d.error}`
  return d.state === 'failed' ? 'Search failed' : 'No release found'
}

export function isMovieRow(v: unknown): v is MovieRow {
  return (
    isMovie(v) &&
    'released' in v &&
    typeof v.released === 'boolean' &&
    'in_library' in v &&
    typeof v.in_library === 'boolean' &&
    'download' in v &&
    (v.download === null || isDownload(v.download)) &&
    'watched' in v &&
    typeof v.watched === 'boolean'
  )
}

export function movieLabel(m: Movie): string {
  return m.year === null ? m.title : `${m.title} (${String(m.year)})`
}

const pseudoCountries = ['xw', 'xe', 'xu']

export function artistLine(a: Artist): string {
  const country =
    a.country === null || pseudoCountries.includes(a.country.toLowerCase())
      ? null
      : a.country.toUpperCase()
  return [a.name, a.kind, country, a.disambiguation].filter((p) => p).join(' · ')
}
