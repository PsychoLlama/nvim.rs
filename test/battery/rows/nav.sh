# shellcheck shell=bash
# The `nav` row, sourced by verify.sh.
#
# The row was first baselined at commit d086fb238f (the B11-1 mechanical shrink, itself
# proven identical to the pre-slice tree by an A/B against a 748f18d8a9
# binary).
#
# The sweep's own work directory is a fixed path (/tmp/nsweep) because
# absolute paths land in quickfix entries, tag stacks and expanded names;
# two runs from different work directories compare as all-different.
#
# All three artifacts are compared, stderr included: the `:tselect`
# listing (print_tag_list) is written to the prompt, which in a headless
# process is stderr, and it is the only view of that function.
