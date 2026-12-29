import { mount } from 'svelte'
import './app.css'
import App from './App.svelte'
import Share from './Share.svelte'
import { log } from './store.svelte.js'
// Mistakes nobody catches still end up in a problem report.
addEventListener('error', (e) => log(e.error?.stack ?? e.message))
addEventListener('unhandledrejection', (e) => log(e.reason?.stack ?? e.reason))
mount(location.hash === '#share' ? Share : App, { target: document.getElementById('app') })
