const vscode = require('vscode');
const { LanguageClient, TransportKind } = require('vscode-languageclient/node');

let client;

async function activate(context) {
    const config = vscode.workspace.getConfiguration('enforceScriptLsp');
    const serverPath = config.get('serverPath');
    if (!serverPath) {
        vscode.window.showErrorMessage('Set enforceScriptLsp.serverPath to the Enforce Script LSP executable.');
        return;
    }

    // Extra source roots (vanilla/Expansion) passed to the server as
    // initializationOptions.dependencyRoots.
    const dependencyRoots = config.get('dependencyRoots') || [];

    // Default preprocessor defines (engine feature flags) passed to the server
    // as initializationOptions.defaultDefines.
    const defaultDefines = config.get('defaultDefines') || [];
    const serverDefines = config.get('serverDefines') ?? ['SERVER'];
    const clientDefines = config.get('clientDefines') || [];
    const activeProfile = config.get('activeProfile') || 'client';
    const lintMaxConcat = config.get('lintMaxConcat');
    const lintMaxLogical = config.get('lintMaxLogical');
    const indexDependencyUsages = config.get('indexDependencyUsages') || false;
    const cacheEnabled = config.get('cacheEnabled') ?? true;
    const nonModdableClasses = config.get('nonModdableClasses') || [];
    const unknownTypeSeverity = config.get('unknownTypeSeverity') || 'warning';

    const initializationOptions = {
        dependencyRoots,
        defaultDefines,
        serverDefines,
        clientDefines,
        activeProfile,
        indexDependencyUsages,
        cacheEnabled,
        nonModdableClasses,
        unknownTypeSeverity,
    };
    if (typeof lintMaxConcat === 'number') initializationOptions.lintMaxConcat = lintMaxConcat;
    if (typeof lintMaxLogical === 'number') initializationOptions.lintMaxLogical = lintMaxLogical;

    client = new LanguageClient(
        'enforceScriptLspLocal',
        'Enforce Script LSP (Local)',
        { run: { command: serverPath, transport: TransportKind.stdio },
          debug: { command: serverPath, transport: TransportKind.stdio } },
        { documentSelector: [{ scheme: 'file', language: 'enforcescript' }],
          outputChannelName: 'Enforce Script LSP (Local)',
          initializationOptions,
          synchronize: {
            fileEvents: [
              vscode.workspace.createFileSystemWatcher('**/config.cpp'),
              vscode.workspace.createFileSystemWatcher('**/*.styles')
            ]
          } }
    );
    context.subscriptions.push(client);
    await client.start();

    context.subscriptions.push(
        vscode.commands.registerCommand('enforceScriptLsp.setDefinesProfile', async () => {
            if (!client) return;
            const picked = await vscode.window.showQuickPick(
                [
                    { label: 'client', description: 'Client profile (without server defines)' },
                    { label: 'server', description: 'Server profile (adds enforceScriptLsp.serverDefines)' }
                ],
                { placeHolder: 'Enforce Script defines profile' }
            );
            if (!picked) return;
            const result = await client.sendRequest('workspace/executeCommand', {
                command: 'enforceScriptLsp.setDefinesProfile',
                arguments: [picked.label]
            });
            vscode.window.showInformationMessage(
                `Enforce Script LSP: profile ${picked.label} (${result ? 'applied' : 'failed'})`
            );
        })
    );
}

async function deactivate() {
    if (client) await client.stop();
}

module.exports = { activate, deactivate };
