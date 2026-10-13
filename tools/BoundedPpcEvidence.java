// SPDX-License-Identifier: MIT
// Generic bounded evidence exporter; game-derived targets/output stay private.
import ghidra.app.script.GhidraScript;
import ghidra.app.cmd.disassemble.DisassembleCommand;
import ghidra.app.decompiler.DecompInterface;
import ghidra.app.decompiler.DecompileResults;
import ghidra.program.model.address.Address;
import ghidra.program.model.address.AddressSet;
import ghidra.program.model.listing.Function;
import ghidra.program.model.listing.Instruction;
import ghidra.program.model.symbol.SourceType;
import java.nio.file.Files;
import java.nio.file.Path;
import java.nio.file.LinkOption;
import java.nio.file.StandardOpenOption;
import java.nio.charset.StandardCharsets;
import java.security.MessageDigest;
import java.util.HexFormat;

public class BoundedPpcEvidence extends GhidraScript {
    private Path privateOutput(String argument) throws Exception {
        String configured = System.getProperty("skate.analysis.privateRoot");
        if (configured == null) throw new IllegalStateException("Use analysis-ghidra.ps1 to set the private output root");
        Path root = Path.of(configured).toAbsolutePath().normalize();
        if (Files.isSymbolicLink(root) || !root.equals(root.toRealPath())) throw new IllegalArgumentException("Private root must not redirect");
        Path output = Path.of(argument).toAbsolutePath().normalize();
        if (output.equals(root) || !output.startsWith(root)) throw new IllegalArgumentException("Analysis output must stay inside workspace private");
        Path parent = root;
        Path relative = root.relativize(output);
        for (int i = 0; i < relative.getNameCount(); i++) {
            String name = relative.getName(i).toString();
            if (name.contains(":") || name.endsWith(".") || name.endsWith(" ")) throw new IllegalArgumentException("Unsupported output filename");
            if (i == relative.getNameCount() - 1) break;
            parent = parent.resolve(name);
            if (!Files.exists(parent, LinkOption.NOFOLLOW_LINKS)) Files.createDirectory(parent);
            if (Files.isSymbolicLink(parent) || !Files.isDirectory(parent, LinkOption.NOFOLLOW_LINKS) || !parent.equals(parent.toRealPath())) {
                throw new IllegalArgumentException("Analysis output parent must be a real private directory");
            }
        }
        if (Files.exists(output, LinkOption.NOFOLLOW_LINKS)) throw new IllegalArgumentException("Refusing to overwrite existing analysis output");
        return output;
    }

    @Override
    public void run() throws Exception {
        String[] args = getScriptArgs();
        if (args.length != 2) throw new IllegalArgumentException("targets.tsv output.txt required");
        Path output = privateOutput(args[1]);
        StringBuilder out = new StringBuilder();
        out.append("language=").append(currentProgram.getLanguageID()).append('\n');
        out.append("compiler_spec=").append(currentProgram.getCompilerSpec().getCompilerSpecID()).append('\n');
        out.append("image_base=").append(currentProgram.getImageBase()).append('\n');
        for (ghidra.program.model.mem.MemoryBlock block : currentProgram.getMemory().getBlocks()) {
            out.append("memory_block=").append(block.getName()).append(" start=").append(block.getStart());
            out.append(" end=").append(block.getEnd()).append(" size=").append(block.getSize()).append('\n');
        }
        out.append("status=bounded disassembly; decompilation hypothesis, not execution evidence\n");
        DecompInterface decomp = new DecompInterface();
        if (!decomp.openProgram(currentProgram)) throw new IllegalStateException(decomp.getLastMessage());
        try {
            for (String line : Files.readAllLines(Path.of(args[0]), StandardCharsets.UTF_8)) {
                if (line.isBlank() || line.startsWith("#")) continue;
                String[] fields = line.split("\\t");
                long rawAddress = Long.parseUnsignedLong(fields[0].replaceFirst("^0x", ""), 16);
                int size = Integer.parseInt(fields[1]);
                if (size <= 0 || size > 4096 || size % 4 != 0) throw new IllegalArgumentException("bounded size 4..4096 required");
                Address start = toAddr(rawAddress);
                AddressSet body = new AddressSet(start, start.add(size - 1));
                byte[] bytes = new byte[size];
                if (currentProgram.getMemory().getBytes(start, bytes) != size) throw new IllegalStateException("short byte read");
                String digest = HexFormat.of().formatHex(MessageDigest.getInstance("SHA-256").digest(bytes));
                out.append("\nfunction=").append(start).append(" bytes=").append(size).append(" sha256=").append(digest).append('\n');
                for (int i = 0; i < size; i += 4) {
                    Address address = start.add(i);
                    DisassembleCommand command = new DisassembleCommand(address, body, false);
                    command.applyTo(currentProgram, monitor);
                    Instruction instruction = currentProgram.getListing().getInstructionAt(address);
                    out.append(address).append('\t').append(HexFormat.of().formatHex(bytes, i, i + 4)).append('\t');
                    out.append(instruction == null ? "UNDECODED" : instruction.toString()).append('\n');
                }
                Function function = currentProgram.getFunctionManager().getFunctionAt(start);
                if (function == null) {
                    function = currentProgram.getFunctionManager().createFunction("bounded_" + start, start, body, SourceType.USER_DEFINED);
                }
                DecompileResults result = decomp.decompileFunction(function, 15, monitor);
                out.append("decompile_completed=").append(result.decompileCompleted()).append('\n');
                if (result.decompileCompleted()) out.append(result.getDecompiledFunction().getC()).append('\n');
                else out.append("decompile_error=").append(result.getErrorMessage()).append('\n');
            }
        } finally {
            decomp.dispose();
        }
        privateOutput(args[1]);
        Files.writeString(output, out.toString(), StandardCharsets.UTF_8, StandardOpenOption.CREATE_NEW, StandardOpenOption.WRITE);
        println("Wrote bounded evidence to " + args[1]);
    }
}
