import { mount } from 'svelte'
import './app.css'
import App from './App.svelte'
import Share from './Share.svelte'
mount(location.hash === '#share' ? Share : App, { target: document.getElementById('app') })
