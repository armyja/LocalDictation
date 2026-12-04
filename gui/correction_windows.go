//go:build windows

package main

import (
	"sync"
	"syscall"
	"unsafe"
)

const (
	gwlExStyle      = -20
	gwlpWndProc     = -4
	wsExNoActivate  = 0x08000000
	wmMouseActivate = 0x0021
	maNoActivate    = 3
	swpNoSize       = 0x0001
	swpNoMove       = 0x0002
	swpNoZOrder     = 0x0004
	swpNoActivate   = 0x0010
	swpFrameChanged = 0x0020
)

var (
	user32                = syscall.NewLazyDLL("user32.dll")
	procGetWindowLongPtrW = user32.NewProc("GetWindowLongPtrW")
	procSetWindowLongPtrW = user32.NewProc("SetWindowLongPtrW")
	procCallWindowProcW   = user32.NewProc("CallWindowProcW")
	procSetWindowPos      = user32.NewProc("SetWindowPos")

	correctionMu      sync.Mutex
	correctionStates  = map[uintptr]*correctionHookState{}
	correctionWndProc = syscall.NewCallback(handleCorrectionWndProc)
)

type correctionHookState struct {
	prevProc  uintptr
	activable bool
}

func handleCorrectionWndProc(hwnd uintptr, msg uint32, wParam, lParam uintptr) uintptr {
	correctionMu.Lock()
	state := correctionStates[hwnd]
	correctionMu.Unlock()
	if state == nil {
		return 0
	}
	if msg == wmMouseActivate && !state.activable {
		return maNoActivate
	}
	ret, _, _ := procCallWindowProcW.Call(state.prevProc, hwnd, uintptr(msg), wParam, lParam)
	return ret
}

func configureCorrectionWindow(hwnd uintptr, activable bool) {
	if hwnd == 0 {
		return
	}
	correctionMu.Lock()
	state, exists := correctionStates[hwnd]
	if !exists {
		prev, _, _ := procSetWindowLongPtrW.Call(hwnd, uintptr(^uintptr(3)), correctionWndProc) // -4 as uintptr
		state = &correctionHookState{prevProc: prev, activable: activable}
		correctionStates[hwnd] = state
	} else {
		state.activable = activable
	}
	correctionMu.Unlock()

	exStyle, _, _ := procGetWindowLongPtrW.Call(hwnd, uintptr(^uintptr(19))) // -20 as uintptr
	if activable {
		exStyle &^= wsExNoActivate
	} else {
		exStyle |= wsExNoActivate
	}
	procSetWindowLongPtrW.Call(hwnd, uintptr(^uintptr(19)), exStyle)
	procSetWindowPos.Call(hwnd, 0, 0, 0, 0, 0, swpNoMove|swpNoSize|swpNoZOrder|swpNoActivate|swpFrameChanged)
	_ = unsafe.Pointer(nil)
}
