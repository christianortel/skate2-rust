// Development-only ReXGlue/Xenia loader oracle. Never linked to Rust player code.
// API usage follows the existing project's read-only guest-inspect helper.
#include <rex/runtime.h>
#include <rex/kernel/init.h>
#include <rex/system/user_module.h>
#include <rex/system/xex_module.h>
#include <cstdio>
#include <filesystem>
#include <fstream>

int main(int argc, char** argv) {
  using rex::X_STATUS;
  if (argc != 3) return 2;
  // Refuse replacement; a changed image requires a new evidence directory.
  std::filesystem::path output(argv[2]);
  if (std::filesystem::exists(output)) return 3;
  rex::Runtime runtime(argv[1]);
  if (runtime.Setup(rex::RuntimeConfig{.kernel_init = rex::kernel::InitializeKernel,
                                     .tool_mode = true}) != X_STATUS_SUCCESS) return 4;
  if (runtime.LoadXexImage("game:\\default.xex") != X_STATUS_SUCCESS) return 5;
  auto module = runtime.kernel_state()->GetExecutableModule();
  if (!module || !module->xex_module()) return 6;
  auto* xex = module->xex_module();
  std::ofstream out(output, std::ios::binary);
  out.write(reinterpret_cast<const char*>(runtime.memory()->TranslateVirtual(xex->base_address())), xex->image_size());
  out.close();
  if (!out) return 7;
  std::printf("base=%08X size=%08X entry=%08X\n", xex->base_address(), xex->image_size(), xex->entry_point());
  for (const auto& section : xex->binary_sections()) {
    std::printf("section=%s address=%08X size=%08X executable=%d\n", section.name.c_str(), section.virtual_address, section.virtual_size, section.executable);
  }
  for (const auto& library : *xex->import_libraries()) {
    std::printf("library=%s imports=%zu\n", library.name.c_str(), library.imports.size());
    for (const auto& fn : library.imports) std::printf("import=%s ordinal=%u value=%08X thunk=%08X\n", library.name.c_str(), fn.ordinal, fn.value_address, fn.thunk_address);
  }
  return 0;
}
