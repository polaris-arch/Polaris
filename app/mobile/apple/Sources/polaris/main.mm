#import <UIKit/UIKit.h>
#include <fcntl.h>
#include <unistd.h>

int main(int argc, char *argv[]) {
    // UIKit starts the process before Rust. If the debugger detaches, let
    // stderr report EPIPE without changing signal handling for other streams.
    (void)fcntl(STDERR_FILENO, F_SETNOSIGPIPE, 1);
    @autoreleasepool {
        return UIApplicationMain(argc, argv, nil, @"PolarisAppDelegate");
    }
}
