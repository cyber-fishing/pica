import { defineConfig } from 'vitepress'

export default defineConfig({
  base: '/pica/',
  title: 'Pica',
  cleanUrls: true,
  lastUpdated: true,

  head: [
    ['link', { rel: 'icon', type: 'image/svg+xml', href: '/pica/pica.svg' }],
    ['meta', { name: 'theme-color', content: '#4f5d95' }],
  ],

  themeConfig: {
    logo: '/pica.svg',
    siteTitle: 'Pica',

    search: {
      provider: 'local',
      options: {
        locales: {
          root: {
            translations: {
              button: {
                buttonText: '搜索文档',
                buttonAriaLabel: '搜索文档',
              },
              modal: {
                noResultsText: '未找到相关内容',
                resetButtonTitle: '清除查询条件',
                footer: {
                  selectText: '选择',
                  navigateText: '切换',
                  closeText: '关闭',
                },
              },
            },
          },
        },
      },
    },

    socialLinks: [
      { icon: 'github', link: 'https://github.com/cyber-fishing/pica' },
    ],

    editLink: {
      pattern: 'https://github.com/cyber-fishing/pica/edit/main/website/:path',
      text: '在 GitHub 上编辑此页',
    },
  },

  locales: {
    root: {
      label: '简体中文',
      lang: 'zh-CN',
      description: '本地 Markdown，原生 GPU 速度，可审阅的 AI 协作工作台。',
      themeConfig: {
        nav: [
          { text: '设计理念', link: '/philosophy' },
          { text: '快速开始', link: '/getting-started' },
          { text: '使用指南', link: '/guide/writing' },
          { text: 'AI Agent', link: '/agents/' },
          { text: '架构与隐私', link: '/architecture' },
          { text: '下载', link: 'https://github.com/cyber-fishing/pica/releases/latest' },
        ],
        sidebar: [
          {
            text: '入门与理念',
            items: [
              { text: '设计意图与界面克制', link: '/philosophy' },
              { text: '安装、更新与快速开始', link: '/getting-started' },
            ],
          },
          {
            text: '使用指南',
            items: [
              { text: '写作、富文本块与实时分屏', link: '/guide/writing' },
              { text: '工作区、知识库与媒体管理', link: '/guide/workspace' },
              { text: '排版引擎、自定义语法与插件', link: '/guide/customization' },
              { text: '备份、同步、导出与发布', link: '/guide/sync-and-export' },
            ],
          },
          {
            text: 'AI 协作与工程',
            items: [
              { text: 'AI Agent 控制面与行内审阅', link: '/agents/' },
              { text: '系统架构、测试护栏与隐私', link: '/architecture' },
              { text: '常见问题与排障（FAQ）', link: '/faq' },
            ],
          },
        ],
        outline: { label: '本页目录', level: [2, 3] },
        docFooter: { prev: '上一页', next: '下一页' },
        lastUpdated: { text: '最后更新' },
        returnToTopLabel: '回到顶部',
        sidebarMenuLabel: '目录',
        darkModeSwitchLabel: '外观',
        langMenuLabel: '切换语言',
        footer: {
          message: '基于 Apache-2.0 协议开源 · 零 Electron、零 WebView、零 unsafe 代码',
          copyright: 'Copyright © cyber-fishing/pica',
        },
      },
    },

    en: {
      label: 'English',
      lang: 'en-US',
      link: '/en/',
      description:
        'Local-first Markdown knowledge workbench with native GPU rendering and reviewable AI-agent edits.',
      themeConfig: {
        nav: [
          { text: 'Philosophy', link: '/en/philosophy' },
          { text: 'Get Started', link: '/en/getting-started' },
          { text: 'User Guide', link: '/en/guide/writing' },
          { text: 'AI Agents', link: '/en/agents/' },
          { text: 'Architecture', link: '/en/architecture' },
          { text: 'Releases', link: 'https://github.com/cyber-fishing/pica/releases/latest' },
        ],
        sidebar: [
          {
            text: 'Start & Philosophy',
            items: [
              { text: 'Design Philosophy & Restraint', link: '/en/philosophy' },
              { text: 'Install, Update & Quick Start', link: '/en/getting-started' },
            ],
          },
          {
            text: 'User Guide',
            items: [
              { text: 'Writing, Rich Blocks & Live Split', link: '/en/guide/writing' },
              { text: 'Workspaces, Knowledge & Media', link: '/en/guide/workspace' },
              { text: 'Typography, Custom Syntax & Plugins', link: '/en/guide/customization' },
              { text: 'Backup, Sync, Export & Publishing', link: '/en/guide/sync-and-export' },
            ],
          },
          {
            text: 'AI Collaboration & Internals',
            items: [
              { text: 'AI Agent Control Plane & Review', link: '/en/agents/' },
              { text: 'Architecture, Guardrails & Privacy', link: '/en/architecture' },
              { text: 'FAQ & Troubleshooting', link: '/en/faq' },
            ],
          },
        ],
        editLink: {
          pattern: 'https://github.com/cyber-fishing/pica/edit/main/website/:path',
          text: 'Edit this page on GitHub',
        },
        outline: { label: 'On this page', level: [2, 3] },
        docFooter: { prev: 'Previous', next: 'Next' },
        lastUpdated: { text: 'Last updated' },
        footer: {
          message: 'Released under Apache-2.0 · Zero Electron, Zero WebView, Zero unsafe code',
          copyright: 'Copyright © cyber-fishing/pica',
        },
      },
    },
  },
})
