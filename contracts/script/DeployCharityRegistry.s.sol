// SPDX-License-Identifier: MIT
pragma solidity 0.8.30;

import {Script, console} from "forge-std/Script.sol";
import {CharityRegistry} from "../src/CharityRegistry.sol";

/// Deploys CharityRegistry. Needs two addresses (not keys) in the environment:
/// REGISTRY_OWNER (kept offline) and REGISTRY_PUBLISHER (the backend's wallet).
contract DeployCharityRegistry is Script {
    function run() external returns (CharityRegistry registry) {
        address owner = vm.envAddress("REGISTRY_OWNER");
        address publisher = vm.envAddress("REGISTRY_PUBLISHER");
        require(owner != publisher, "owner and publisher must be different wallets");

        vm.startBroadcast();
        registry = new CharityRegistry(owner, publisher);
        vm.stopBroadcast();
        console.log("CharityRegistry:", address(registry));
    }
}
