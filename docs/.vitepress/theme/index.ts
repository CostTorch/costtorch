import DefaultTheme from 'vitepress/theme'
import { h } from 'vue'
import './style.css'

export default {
  extends: DefaultTheme,
  // The default footer is hidden on pages with a sidebar.
  Layout: () => h(DefaultTheme.Layout, null, {
    'doc-after': () => h('aside', { class: 'credits' }, [
      'FOCUS™ is a trademark of Joint Development Foundation Projects, LLC. ',
      h('a', { href: '/notices.html' }, 'Licenses and trademarks'),
    ]),
  }),
}
