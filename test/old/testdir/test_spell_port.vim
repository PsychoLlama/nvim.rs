" Port-authored cases beside upstream's test_spell.vim, which stays verbatim.

source check.vim
CheckFeature spell
source screendump.vim
source view_util.vim

" Nvim.rs: a search that runs out of 'spellsuggest' time answers with what it
" found. It used to set got_int, which the script read as CTRL-C: every one of
" these raised Vim:Interrupt (and Test_spellsuggest_option_file did, under
" load, past the default 5 s).
func Test_spellsuggest_option_timeout()
  set spell spellsuggest=best,timeout:1
  for word in ['theribal', 'teribal', 'antidisestablishmentarianismus']
    call assert_equal(v:t_list, type(spellsuggest(word, 2)))
  endfor
  let reached = 1
  call assert_equal(1, reached)
  set spellsuggest& spell&
endfunc
