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

export type Movie = {
  tmdb_id: number
  title: string
  year: number | null
  poster_url: string | null
}

export type MovieRow = Movie & { released: boolean }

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

export function isMovieRow(v: unknown): v is MovieRow {
  return isMovie(v) && 'released' in v && typeof v.released === 'boolean'
}

export function movieLabel(m: Movie): string {
  return m.year === null ? m.title : `${m.title} (${String(m.year)})`
}
