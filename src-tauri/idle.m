// Even Memory scheduler gate (WP6): native macOS idle + power probe.
//
// FFI helpers for src/idle.rs. Input idle via the IOHIDSystem registry's
// HIDIdleTime property (nanoseconds), AC/battery via the IOPowerSources API,
// display sleep via CoreGraphics. All best-effort: -1 means "unknown" and
// callers treat unknown conservatively (never start consolidation on a failed
// probe). No subprocesses, no private APIs.

#import <CoreGraphics/CoreGraphics.h>
#import <IOKit/IOKitLib.h>
#import <IOKit/ps/IOPSKeys.h>
#import <IOKit/ps/IOPowerSources.h>
#import <mach/mach.h>
#import <stdint.h>

// Seconds since the last HID (keyboard/mouse/trackpad) event, or -1 when the
// registry property is unavailable or unreadable.
int64_t even_input_idle_secs(void) {
    io_service_t service =
        IOServiceGetMatchingService(MACH_PORT_NULL, IOServiceMatching("IOHIDSystem"));
    if (service == IO_OBJECT_NULL) {
        return -1;
    }
    CFTypeRef prop =
        IORegistryEntryCreateCFProperty(service, CFSTR("HIDIdleTime"), kCFAllocatorDefault, 0);
    IOObjectRelease(service);
    if (prop == NULL) {
        return -1;
    }
    int64_t nanos = -1;
    if (CFGetTypeID(prop) == CFNumberGetTypeID()) {
        CFNumberGetValue((CFNumberRef)prop, kCFNumberSInt64Type, &nanos);
    }
    CFRelease(prop);
    if (nanos < 0) {
        return -1;
    }
    return nanos / 1000000000LL;
}

// 1 = on AC power, 0 = on battery, -1 = unknown.
// IOPowerSources requires the snapshot blob: passing NULL yields no sources at
// all. A machine with no power sources (desktop Mac) is by definition on AC.
int even_on_ac_power(void) {
    CFTypeRef blob = IOPSCopyPowerSourcesInfo();
    if (blob == NULL) {
        return -1;
    }
    CFArrayRef list = IOPSCopyPowerSourcesList(blob);
    if (list == NULL) {
        CFRelease(blob);
        return -1;
    }
    if (CFArrayGetCount(list) == 0) {
        CFRelease(list);
        CFRelease(blob);
        return 1;
    }
    CFDictionaryRef ps =
        IOPSGetPowerSourceDescription(blob, CFArrayGetValueAtIndex(list, 0));
    int rc = -1;
    if (ps != NULL) {
        CFTypeRef state = CFDictionaryGetValue(ps, CFSTR(kIOPSPowerSourceStateKey));
        if (state != NULL && CFGetTypeID(state) == CFStringGetTypeID()) {
            CFStringRef s = (CFStringRef)state;
            if (CFStringCompare(s, CFSTR(kIOPSACPowerValue), 0) == kCFCompareEqualTo) {
                rc = 1;
            } else if (CFStringCompare(s, CFSTR(kIOPSBatteryPowerValue), 0) == kCFCompareEqualTo) {
                rc = 0;
            }
        }
    }
    CFRelease(list);
    CFRelease(blob);
    return rc;
}

// 1 = display asleep, 0 = awake. Main display only; best-effort.
int even_display_asleep(void) {
    return CGDisplayIsAsleep(CGMainDisplayID()) ? 1 : 0;
}
