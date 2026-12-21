#import <Foundation/Foundation.h>
#import <ServiceManagement/ServiceManagement.h>
#include <stdint.h>

// 0 queries, 1 registers, 2 unregisters. Only the installed main app is
// eligible. The debug executable, test runners and candidate bundle fail closed.
int32_t aum_login_item(int32_t operation) {
    @autoreleasepool {
        if (@available(macOS 13.0, *)) {
            NSBundle *bundle = NSBundle.mainBundle;
            if (![bundle.bundleIdentifier isEqualToString:@"io.github.john1010cmd.agentusagemonitor"] ||
                ![bundle.bundleURL.pathExtension isEqualToString:@"app"]) return 0;
            SMAppService *service = SMAppService.mainAppService;
            switch (operation) {
                case 0: break;
                case 1:
                    if (service.status != SMAppServiceStatusNotRegistered ||
                        ![service registerAndReturnError:NULL]) return -1;
                    break;
                case 2:
                    if ((service.status != SMAppServiceStatusEnabled &&
                         service.status != SMAppServiceStatusRequiresApproval) ||
                        ![service unregisterAndReturnError:NULL]) return -1;
                    break;
                default: return -1;
            }
            switch (service.status) {
                case SMAppServiceStatusEnabled: return 2;
                case SMAppServiceStatusRequiresApproval: return 3;
                case SMAppServiceStatusNotRegistered: return 1;
                default: return 0;
            }
        }
        return 0;
    }
}
