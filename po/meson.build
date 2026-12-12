# The catalogues are kept in step by build-aux/translations.py (`make po`),
# not by the targets this adds (jewelcase-pot, jewelcase-update-po): they
# miss texts inside Rust macros and would drop their translations.
i18n.gettext(gettext_package, preset: 'glib')

# Every text is in every catalogue, translated. Not where the tools or the
# source's own checks aren't (the Flatpak's build runs no tests).
xgettext = find_program('xgettext', required: false)
if xgettext.found()
  test(
    'translations',
    find_program(meson.project_source_root() / 'build-aux' / 'translations.py'),
    args: ['--check'],
  )
endif
