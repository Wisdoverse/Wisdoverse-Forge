import { spawnSync } from 'node:child_process'
import fs from 'node:fs'
import os from 'node:os'
import path from 'node:path'
import { describe, expect, it } from 'vitest'

const projectRoot = path.resolve(import.meta.dirname, '../../..')
const entrypoint = fs.readFileSync(
  path.join(projectRoot, 'docker/scripts/agent-entrypoint.sh'),
  'utf8'
)
const packagedHarness = path.join(projectRoot, 'docker/agent-harness')
const layouts = [
  {
    tool: 'codex',
    guide: '.codex/AGENTS.md',
    commands: '.codex/prompts',
    skills: '.agents/skills',
  },
  {
    tool: 'claude',
    guide: '.claude/CLAUDE.md',
    commands: '.claude/commands',
    skills: '.claude/skills',
  },
]

describe.each(layouts)('$tool', ({ tool, guide, commands, skills }) => {
  describe.each([
    { homeState: 'fresh home', reused: false },
    { homeState: 'reused home', reused: true },
  ])('$homeState', ({ reused }) => {
    it('prop_contract_drift_container_cli_installs_harness_and_skills', () => {
      const setup = entrypoint.match(
        /\n(SKILLS_GLOBAL=[\s\S]*?)\napply_agentforge_context_envelope\(\) \{/
      )?.[1]
      expect(setup).toBeDefined()
      const home = fs.mkdtempSync(path.join(os.tmpdir(), 'forge-container-cli-'))
      try {
        const harness = path.join(home, '.agentforge/harness')
        fs.cpSync(packagedHarness, harness, { recursive: true })
        for (const [layer, name] of [
          ['global', 'shared'],
          ['global', 'global-only'],
          ['project', 'shared'],
        ]) {
          const skill = path.join(home, '.agentforge/skills', layer, name)
          fs.mkdirSync(skill, { recursive: true })
          fs.writeFileSync(path.join(skill, 'SKILL.md'), layer)
        }
        const guidePath = path.join(home, guide)
        const commandDir = path.join(home, commands)
        const testCommand = path.join(commandDir, 'test.md')
        if (reused) {
          fs.mkdirSync(commandDir, { recursive: true })
          fs.writeFileSync(guidePath, 'old bundled guide')
          fs.writeFileSync(testCommand, 'user command')
          fs.symlinkSync(path.join(home, 'retired-command.md'), path.join(commandDir, 'ship.md'))
        }

        for (let run = 0; run < 2; run++) {
          const result = spawnSync('bash', ['--noprofile', '--norc', '-s'], {
            cwd: home,
            env: {
              HOME: home,
              TMPDIR: home,
              PATH: '/usr/bin:/bin',
              CLI_TOOL: tool,
              AGENTFORGE_CLI_TOOL: tool,
            },
            input: setup?.replaceAll('/home/agent', '${HOME}'),
            encoding: 'utf8',
            timeout: 5000,
          })
          expect(result.error).toBeUndefined()
          expect(result.status, result.stderr).toBe(0)
          expect(fs.existsSync(guidePath), guide).toBe(true)
          expect(fs.readFileSync(guidePath)).toEqual(
            fs.readFileSync(path.join(harness, 'CLAUDE.md'))
          )
          for (const name of ['ship.md', 'status.md']) {
            expect(fs.readlinkSync(path.join(commandDir, name))).toBe(
              path.join(harness, 'commands', name)
            )
          }
          if (reused) {
            expect(fs.lstatSync(testCommand).isFile()).toBe(true)
            expect(fs.readFileSync(testCommand, 'utf8')).toBe('user command')
          } else {
            expect(fs.readlinkSync(testCommand)).toBe(path.join(harness, 'commands/test.md'))
          }
          for (const [name, layer] of [
            ['shared', 'project'],
            ['global-only', 'global'],
          ]) {
            const skill = path.join(skills, name, 'SKILL.md')
            expect(fs.realpathSync(path.join(home, skill))).toBe(
              fs.realpathSync(path.join(home, '.agentforge/skills', layer, name, 'SKILL.md'))
            )
          }
          expect(fs.existsSync(path.join(home, '.codex/skills'))).toBe(false)
        }
      } finally {
        fs.rmSync(home, { recursive: true, force: true })
      }
    })
  })
})
