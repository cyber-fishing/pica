import { defineComponent, h } from 'vue'
import { withBase } from 'vitepress'
import DefaultTheme from 'vitepress/theme'
import './custom.css'

const PicaShot = defineComponent({
  name: 'PicaShot',
  props: {
    src: { type: String, default: '' },
    light: { type: String, default: '' },
    dark: { type: String, default: '' },
    alt: { type: String, required: true },
    altDark: { type: String, default: '' },
  },
  setup(props) {
    return () => {
      if (props.light && props.dark) {
        return h('div', { class: 'pica-shot' }, [
          h('img', {
            class: 'pica-shot-light',
            src: withBase(props.light),
            alt: props.alt,
          }),
          h('img', {
            class: 'pica-shot-dark',
            src: withBase(props.dark),
            alt: props.altDark || props.alt,
          }),
        ])
      }
      return h('div', { class: 'pica-shot' }, [
        h('img', {
          src: withBase(props.src || props.light),
          alt: props.alt,
        }),
      ])
    }
  },
})

export default {
  extends: DefaultTheme,
  enhanceApp({ app }: { app: { component: (name: string, comp: unknown) => void } }) {
    app.component('PicaShot', PicaShot)
  },
}
