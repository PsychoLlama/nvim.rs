" Port-authored cases beside upstream's test_substitute.vim, which stays verbatim.

" :smagic and :snomagic force 'magic' for their own pattern only: a search
" an expression in the replacement runs follows the option, and so does
" everything after the command.
func Test_submagic_scope()
  new
  call setline(1, ['x', 'axb', 'a.b'])
  let g:found = []
  snomagic/x/\=add(g:found, search('a.b', 'nw'))[0]/
  call assert_equal([2], g:found)
  call assert_equal('2', getline(1))

  set nomagic
  let g:found = []
  call setline(1, 'x')
  smagic/x/\=add(g:found, search('a.b', 'nw'))[0]/
  call assert_equal([3], g:found)
  call assert_equal('3', getline(1))
  set magic

  call setline(1, 'x')
  snomagic/x/y/
  call assert_equal(2, search('a.b', 'nw'))
  unlet g:found
  bwipe!
endfunc

" vim: shiftwidth=2 sts=2 expandtab
