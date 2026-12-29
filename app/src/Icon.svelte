<script module>
  // Line icons on a 24 by 24 grid. "f" at the start means filled.
  const P = {
    sparkle: 'M10 4l1.9 5.1L17 11l-5.1 1.9L10 18l-1.9-5.1L3 11l5.1-1.9zM18.5 14.5l.9 2.1 2.1.9-2.1.9-.9 2.1-.9-2.1-2.1-.9 2.1-.9z',
    play: 'fM8 5.2v13.6a1 1 0 0 0 1.5.86l11-6.8a1 1 0 0 0 0-1.72l-11-6.8A1 1 0 0 0 8 5.2Z', pause: 'fM7 5h3.5v14H7zM13.5 5H17v14h-3.5z',
    back: 'M19 12H5M11 6l-6 6 6 6', left: 'M15 6l-6 6 6 6', right: 'M9 6l6 6-6 6', close: 'M6 6l12 12M18 6L6 18', check: 'M5 12.5l4.5 4.5L19 7.5', select: 'M4 4h16v16H4zM8 12.5l3 3 5.5-6.5', minus: 'M5 12h14', plus: 'M12 5v14M5 12h14',
    undo: 'M9 14L4 9l5-5M4 9h10a6 6 0 0 1 0 12h-3', redo: 'M15 14l5-5-5-5M20 9H10a6 6 0 0 0 0 12h3',
    split: 'M12 3v18M8 8H4v8h4M16 8h4v8h-4', trash: 'M4 7h16M9 7V4h6v3M6 7l1 13h10l1-13M10 11v5M14 11v5',
    text: 'M5 7V5h14v2M12 5v14M9 19h6', shapes: 'M12 3.5l4 6.5H8zM4 14h6.5v6.5H4zM17 14a3.3 3.3 0 1 1 0 6.6 3.3 3.3 0 0 1 0-6.6Z', search: 'M11 4a7 7 0 1 1 0 14 7 7 0 0 1 0-14ZM16 16l4.5 4.5', zoom: 'M11 4a7 7 0 1 1 0 14 7 7 0 0 1 0-14ZM16 16l4.5 4.5M11 8v6M8 11h6',
    music: 'M9 18V6l11-2v12M9 18a2.5 2.5 0 1 1-5 0 2.5 2.5 0 0 1 5 0ZM20 16a2.5 2.5 0 1 1-5 0 2.5 2.5 0 0 1 5 0Z', film: 'M4 5h16v14H4zM8 5v14M16 5v14M4 9.7h4M4 14.3h4M16 9.7h4M16 14.3h4',
    board: 'M4 4h6.500v6.500H4zM13.500 4H20v6.500h-6.500zM4 13.500h6.500V20H4zM18.500 18V13l-3.500.8V19M18.500 18a1.700 1.700 0 1 1-3.500 0', stop: 'fM6.5 6.5h11v11h-11z',
    comp: 'M3 6h11v12H3zM17 7.5v9M20.500 9v6', subs: 'M3 5h18v14H3zM6.500 14.500h6M15.500 14.500h2M6.500 11h2M11.500 11h6', shuffle: 'M3 7h3.500c5 0 6 10 11 10H21M3 17h3.500c1.700 0 2.900-1.200 4-2.800M13.500 9.800c1.100-1.600 2.300-2.800 4-2.800H21M18 4l3 3-3 3M18 14l3 3-3 3', file: 'M6 3h8l4 4v14H6zM14 3v4h4M12 11v6M9 14h6',
    save: 'M12 4v11M7 10.5l5 5 5-5M4 20h16', share: 'M12 15V4M7.5 8L12 3.5 16.5 8M5 12v8h14v-8', edit: 'M4 20l1-4L16 5l3 3L8 19zM13.5 7.5l3 3', copy: 'M9 9h11v11H9zM5 15H4V4h11v1',
    folder: 'M3 6h6l2 2.5h10V19H3z', settings: 'M4 7h9M17 7h3M4 17h3M11 17h9M15 4.7a2.3 2.3 0 1 1 0 4.6 2.3 2.3 0 0 1 0-4.6ZM9 14.7a2.3 2.3 0 1 1 0 4.6 2.3 2.3 0 0 1 0-4.6Z', clips: 'M4 4h7v7H4zM13 4h7v7h-7zM4 13h7v7H4zM13 13h7v7h-7z',
    volume: 'M4 9.5v5h3.5L12 18.5v-13L7.5 9.5zM15.5 9a4 4 0 0 1 0 6M18 6.5a8 8 0 0 1 0 11', muted: 'M4 9.5v5h3.5L12 18.5v-13L7.5 9.5zM16 9.5l5 5M21 9.5l-5 5',
    mic: 'M12 3a3 3 0 0 1 3 3v5a3 3 0 0 1-6 0V6a3 3 0 0 1 3-3ZM6 11a6 6 0 0 0 12 0M12 17v4', game: 'M7.5 7h9a5 5 0 0 1 5 5.5c0 3-1 5-2.800 5-1.700 0-2.200-2.5-3.700-2.5H9c-1.5 0-2 2.5-3.700 2.5-1.800 0-2.800-2-2.800-5A5 5 0 0 1 7.5 7ZM8 9.5v3M6.5 11h3M15.5 11h.01M17.5 12.5h.01',
    discord: 'M4 5h16v11h-8l-5 4v-4H4zM8.5 10.5h.01M12 10.5h.01M15.5 10.5h.01', app: 'M4 5h16v14H4zM4 9h16M7 7h.01', screen: 'M3 4h18v12H3zM9 20h6M12 16v4', info: 'M12 3.5a8.5 8.5 0 1 1 0 17 8.5 8.5 0 0 1 0-17ZM12 11v5M12 8h.01',
    full: 'M2.5 8h19v8h-19z', wide: 'M4 7h16v10H4z', tall: 'M8 3.5h8v17H8z',
  }
</script>
<script>
  let { name, size = 18 } = $props()
  const d = $derived(P[name]), solid = $derived(d[0] === 'f')
</script>
<svg width={size} height={size} viewBox="0 0 24 24" aria-hidden="true" fill={solid ? 'currentColor' : 'none'} stroke={solid ? 'none' : 'currentColor'} stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round"><path d={solid ? d.slice(1) : d} /></svg>
<style>svg { display: block; flex: none; }</style>
