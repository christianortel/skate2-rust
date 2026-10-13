// SPDX-License-Identifier: MIT
// Keep game-derived reports under this workspace's ignored private directory.
import fs from 'node:fs';
import path from 'node:path';
import {fileURLToPath} from 'node:url';

const workspace = fs.realpathSync(path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..'));
const privateRoot = path.join(workspace, 'private');

export function validatePrivateOutput(outputPath, createParents = false) {
    const output = path.resolve(outputPath);
    const relative = path.relative(privateRoot, output);
    if (!relative || relative === '..' || relative.startsWith('..' + path.sep) || path.isAbsolute(relative)) {
        throw new Error('Analysis output must be a new file inside this workspace private directory');
    }
    // Reject Windows alternate streams and ambiguous filename components on every host.
    const parts = relative.split(path.sep);
    if (parts.some(part => /[\\/:]/.test(part) || /[. ]$/.test(part))) {
        throw new Error('Unsupported analysis output filename');
    }
    let current = workspace;
    for (const component of ['private', ...parts.slice(0, -1)]) {
        current = path.join(current, component);
        if (!fs.existsSync(current)) {
            if (!createParents) continue;
            fs.mkdirSync(current);
        }
        if (fs.existsSync(current)) {
            const stat = fs.lstatSync(current);
            if (stat.isSymbolicLink() || !stat.isDirectory()) throw new Error('Analysis output parent must be a real private directory');
        }
    }
    // lstat also detects a dangling symlink, which existsSync deliberately does not.
    try {
        fs.lstatSync(output);
        throw new Error('Refusing to overwrite existing analysis output');
    } catch (error) {
        if (error.code !== 'ENOENT') throw error;
    }
    return output;
}

export function writePrivateReport(outputPath, text) {
    const output = validatePrivateOutput(outputPath, true);
    fs.writeFileSync(output, text, {encoding:'utf8', flag:'wx'});
}
