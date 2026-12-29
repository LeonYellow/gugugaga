# GuguGaga points ZDOTDIR here for one file. It goes back to the user's own first, so zsh reads
# the rest of their configuration as usual; then the shell learns to say where it is and what ended.
if [[ -n ${GUGUGAGA_ZDOTDIR+x} ]]; then
	export ZDOTDIR=$GUGUGAGA_ZDOTDIR
	unset GUGUGAGA_ZDOTDIR
else
	unset ZDOTDIR
fi
[[ -r ${ZDOTDIR:-$HOME}/.zshenv ]] && builtin source -- ${ZDOTDIR:-$HOME}/.zshenv

if [[ -o interactive ]]; then
	_gugugaga_folder() {
		emulate -L zsh
		setopt extendedglob
		local LC_ALL=C
		builtin printf '\e]7;file://localhost%s\a' "${PWD//(#m)[^a-zA-Z0-9\/._~-]/%${(l:2::0:)$(([##16]#MATCH))}}"
	}
	_gugugaga_prompt() {
		local code=$?
		if [[ -n ${GUGUGAGA_BIN-} ]]; then
			# After the user's own files, which may set PATH anew.
			path=($GUGUGAGA_BIN ${path:#$GUGUGAGA_BIN})
			unset GUGUGAGA_BIN
		fi
		if [[ -n $_gugugaga_running ]]; then
			builtin printf '\e]133;D;%s\a' $code
			_gugugaga_running=
		fi
		_gugugaga_folder
		builtin printf '\e]133;A\a'
	}
	_gugugaga_run() {
		_gugugaga_running=1
		builtin printf '\e]133;C\a'
	}
	typeset -ga precmd_functions preexec_functions
	precmd_functions+=(_gugugaga_prompt)
	preexec_functions+=(_gugugaga_run)
fi
