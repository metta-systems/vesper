# metta-system (doc/split-repos.md): the dispatcher, the component loader, the log server, the shell and the filesystem

# Sort components alphabetically!
# metta-system's EL0 components (in `user_components`)
metta_system_components := 'component-loader fat-fs log-server root-dispatcher shell'

# metta-system's host tests
_test-host-metta-system: (_host-test 'vesper-fat' 'fat') (_host-test 'shell' 'commands') _test-dispatcher-host

_test-metta-system: _test-host-metta-system

# Run the root dispatcher's host tests: the highest runnable priority first, round-robin within a priority, the starvation guard
_test-dispatcher-host: (_host-test 'root-dispatcher' 'policy')

# metta-system's host lints
_clippy-host-metta-system: (_host-clippy 'vesper-fat' 'fat') (_host-clippy 'shell' 'commands')
