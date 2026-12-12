const path = require('node:path')
const { runTests } = require('@vscode/test-electron')

runTests({
  vscodeExecutablePath: process.env.VSCODE_EXECUTABLE_PATH,
  extensionDevelopmentPath: path.resolve(__dirname, '..'),
  extensionTestsPath: path.resolve(__dirname, 'suite.cjs'),
  launchArgs: ['--disable-extensions', '--disable-gpu'],
}).catch(error => { console.error(error); process.exitCode = 1 })
